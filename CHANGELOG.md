# Changelog

All notable changes to this project are documented here. The format loosely
follows [Keep a Changelog](https://keepachangelog.com/); versions track the
`VERSION` file.

## [Unreleased]

### Changed

- Board Attention classifies projected attempts once for its counts, band,
  `b` filter, folding and empty hints. Retries sharing a participant remain
  distinct, and a finalized decision never settles an attempt whose Plan or
  Room evidence conflicts (a missing Plan id does not block it, since managed
  workers record only their lease); failed/rejected tasks keep rework reviews
  visible. Versioned call/task read keys prevent old
  participant or foreign-Plan markers from hiding unread work. Reading still
  never acknowledges Room messages or accepts results ([#756](https://github.com/eightmm/oh-my-setting/issues/756)).
- `oms land` on a GitHub remote now opens a pull request and stops at
  `awaiting-merge` after CI (exit 0); it merges only with `--merge`, and then
  installs when GitHub's squash or merge commit holds the head's tree directly
  on the checked base. The PR body carries Summary, Motivation (`--why` or the
  commit bodies) and Verification sections, and the default head branch is
  `oms/<type>/<slug>` from the commit subject. `--direct` to GitHub is limited
  to a docs-only change of at most 2 lines, `OMS_LAND_MODE=auto` is gone, and
  `agent-plan finish --landed-commit` accepts the head of a squash-merged PR.
  The command guard refuses an agent's `git commit` on main/master and
  `git push` to it outside a landing run. Global rules, templates and skills
  describe this pull-request workflow for every OMS project.
- `oms land --merge` can mark an existing same-repository Draft PR ready after
  CI succeeds for the reviewed head. Fresh PR checks before and after readiness
  refuse changed or uncertain state, and the merge still matches the reviewed
  commit. Publish-only land keeps drafts unchanged ([#752](https://github.com/eightmm/oh-my-setting/issues/752)).

### Added

- `plugins/claude-code` is an optional Claude Code mod, `oms-panel`: the
  `/oms-panel` command opens a read-only pane that draws the schema-1
  `oms dashboard --json` projection in four tabs and refreshes while it is
  drawn. It starts no other process and is checked with `claude plugin test`
  against fixtures. Live rendering is unverified and the marketplace does not
  list it yet.
- `docs/examples/agent-adapter-conformance.sh` is a reference check of the
  one-shot custom adapter contract: adapter name, bounded `--version`/`--help`
  probes and, with `--run`, read and write calls in a throwaway repository
  (exit, stdout answer, no leftover process group, unchanged prompt, no commit,
  no `.oms`, clean worktree on read). `--self-test` checks it against stubs.
- `oms connect-services --account antigravity:ID --home PATH` registers a
  local Antigravity ADC profile home (`--verify`, `--remove`; `--repair` is
  refused). Records live in `provider-accounts.antigravity.json` and
  `antigravity-account-receipts.json` under the shared account lock; the held
  home and profile are re-checked before writing, profile bytes are never read,
  and empty or malformed metadata or a row missing its receipt is refused.
  Runtime routing still never selects these accounts; login and the served
  identity remain unverified.
- A Main write guard for Claude Code. A panel Overall Main's `Edit`, `Write`,
  `MultiEdit` and `NotebookEdit` calls are refused inside the repository it
  manages and its linked worktrees, with the dispatch routes named. Provider
  Leads, workers, solo sessions and other paths are unchanged; Bash changes and
  Codex/Antigravity Mains are not judged. `OMS_MAIN_WRITE_GUARD=0` at panel
  start turns it off, and the panel passes that switch to its Main. A Main
  writes `--brief-file` briefs to session scratch or `TMPDIR`, since a brief
  inside the checkout is refused too. The Claude hook schema moves to 13.
- The panel reader's Files view (`f`) shows a worker's declared scope and
  changed files as a directory tree with `+N -M`, marks files outside its scope
  or shared with another live write worker, opens a file's coloured diff with
  Enter, and opens it read-only with `o` (tmux popup) or `O` (split pane). The
  board's worker rows carry a `files N/M` segment with an overlap mark, and
  diff file headers, hunk headers, additions and removals each get their own
  style.
- `oms doctor --security` counts Claude Code permission prompts per session and
  day as an approval-fatigue signal (PR #186), scans provider state for
  secret-scanner hits with `--residue` (PR #188), and reports project-scope
  settings, sandbox fallback and domain rows and the names, never values, of
  credential-shaped environment variables (PR #196). `--sandbox` reports
  container socket reach and guard coverage (PR #190); `--mcp --probe-tools
  NAME` pins one stdio server's full tool definitions (PR #191).
- `oms cleanup` reports leftover `oms/*` work branches, read-only (PR #187);
  `oms land conflicts` previews pairwise merge conflicts among them (PR #200).
- A checked OpenTelemetry GenAI name map for OMS record fields (PR #189).
- `patch-admit --red-check` notes, as advice, whether a patch's tests fail on
  the base (PR #192); security advice also flags files that run on open,
  checkout, commit or install (PR #199).
- The resume hook marks a handoff digest as picked up (PR #193);
  `agent-memory append` warns when a note contradicts an active one (PR #194)
  and `agent-memory hygiene` reports cold notes, notes duplicated in
  instruction files and an over-cap Claude memory index (PR #201).
- A worker's closing claim without a matching verify receipt is flagged
  (PR #195); verify receipts flag an exit 0 that ran zero tests and record the
  environment (PR #203).
- `oms agent-events show --bundle` is a read-only post-mortem of one attempt with a
  transcript tool timeline (PR #197); `harness-eval --repeat` measures
  consistency against an advisory cost baseline (PR #198).
- The command guard counts repeated refusals and can note secret reads
  (`OMS_COMMAND_GUARD_NOTE`, opt-in) (PR #204).
- Panel: opt-in title counts and a done-class attention notice (PR #205), wait
  ages and a since-you-looked line on Attention (PR #202), `--sessions`
  filters and `--count`, `--next-attention` (PR #206), a `/` call filter
  (PR #207), `--compare TASK` (PR #208), `--log [--follow]` (PR #209), and
  reported-quota pace in the provider snapshot, strip and `--usage` (PR #210).
- `scripts/lib/gate_timings.py` tabulates gate stages and CI job, suite and
  test seconds from existing logs (PR #212).

- `OMS_PANEL_ATTENTION_CMD` runs the person's own notifier, with the attention
  summary on stdin, when a call or message newly waits; one notifier runs at a
  time, its process group is killed after a timeout or when the panel
  re-executes (PR #28).
- Run capsules record the conda environment, loaded modules, host and a fixed
  list of environment variables; withheld exports leave no file (PR #29).
- Memory recall returns how a failure was fixed and its recorded next step,
  each only when the text passes the secret scan in both its raw and indexed
  spelling (PR #30).
- The Project Graph indexes Jupyter notebook code cells as Python symbols
  anchored to their cell and file line; outputs and Markdown cells are never
  read, line magics are blanked only where a new logical line starts, and
  notebooks stay out of search, context ranking and test-path edges (PR #32).
- `oms ci-status` protection reports whether the gate job is a required check
  on the branch (PR #33).
- `oms plan-from-spec --validate-spec` (and `oms intent adopt`, which relays
  it) prints advisory `warning: spec:` lines on stderr for an open decision
  still listed, no success criteria, and missing or reused criterion ids; the
  exit code and acceptance verdict do not change (PR #36).
- The resume block can carry the newest pins and the notes ranked for the
  active task's goal (PR #35).
- `oms context-inspect --verify-current` re-hashes each recorded pack's
  sources on disk and reports them unchanged, changed, missing or unreadable;
  symlinks are not followed and reads stop at 2 MiB. It refuses `--compare`.

- A main swap no longer waits for an active land, and it follows a room
  rollover that happens during the handoff.
- A swapped-in main inherits its predecessor's workers, reviews and plan
  completions only through the room's ordered swap chain; an attempt from a
  different provider or another repository is not adopted.
- `oms agent-memory supersede --id ID --text NEW` and `retire --id ID --reason TEXT`
  append a note linked to an earlier one (by its JSON `event_id`); search, recall,
  provider context and pins omit superseded and retired notes, and
  `--include-superseded` shows them marked.
- One panel key table drives the root bindings, the F12 summary, the `?`
  overlay and the footer hints, so they cannot drift apart.
- Plan rows and task Detail say what a ready or blocked task waits on (PR #19).
  Boards publish attention counts as a tmux window option (PR #20). An opt-in
  terminal bell rings when a call or message newly waits on the person (PR #18).
- Council seats that exit 0 without a usable answer (empty, blocked,
  truncated or a broken deliberation) record `answer_quality`, review-council
  seats included, and `oms panel --results` and the Debate tab label them as
  non-answers instead of showing their text. A rejected deliberation repair
  leaves no stale index row.
- The terminal panel guide has a provider coverage matrix (launch, observe,
  subagents, usage, attach, resume, stop) with code anchors and fixture tests,
  and states the dashboard's managed-only scope against the panel's native
  reads.
- Write dispatches refuse a scope that overlaps a joined main's declaration or
  a call's joined write declaration until the controller records that call's
  structured result or its parent reads the call's result handoff; there is no
  override. Liveness is read from joined state only, so a superseded main that
  never left keeps its scopes (an over-lock). A finished write call's id is
  single-use across the room lineage, and the refusal prints the exact
  `oms room scope --repo PATH --id ROOM --participant ID --clear` recovery.
- A failing automatic review launches one rework continuation from durable
  facts: the reviewer's recorded reservation, the writer's recorded delivery,
  and the reworked attempt still being the newest of its task. A newer manual
  continuation makes it refuse with a recorded reason.
- `OMS_TICK_WAKE=1` lets the hourly tick prompt an idle panel main that has
  ready plan work or a waiting autopilot proposal. With no live panel main, it
  instead resumes the approved autopilot contract headlessly through the
  receipt's own `oms autopilot run --proposal FILE --expected-proposal-sha256
  SHA` continuation, once per run. It never creates a proposal, overrides a
  park or starts an interactive main. Wakes and resumes share 6 per UTC day.
- An idle main with no ready plan work runs discovery bound to the current
  plan, and artifact index rows carry their task and review round.
- Every `oms patch-land` rejection names its next step in the failure ledger.

- A reviewed worker patch landed inside a batch commit finalizes `--outcome
  accepted --landed-commit SHA` and closes its plan task when the landed range
  contains a commit that applies that exact patch, the landed tree still holds
  it on the patch paths, admission evidence and the verifier pass; any refusal
  leaves the plan task unchanged.

- `oms panel --metrics` reports organization-level coordination: concurrent
  write pairs with overlapping scopes (duplicate work), the input growth of later
  write rounds over the first (handoff rework), blocking reviews split by same or
  different provider family with later accepted fixes (cross-agent catches), and
  owner decisions per provider and role; undecidable rows count as unknown.

- The project graph records environment variables as `env:<NAME>` nodes with
  `reads_env` edges from the shell and Python code that reads them, so
  `oms graph project blast` and `find` name an env var's consumers; cached
  graphs rebuild through the parser version bump.
- A report-only investigate worker stopped by its guard or by timeout keeps
  its scratch for the owner: stderr, a local artifact bullet and the artifact
  index row name the path, and gc collects it once the owner settles the task
  or it ages out.
- `oms report bug|feature` previews a privacy-checked upstream issue: the
  generated metadata is an allowlist (OMS version and commit, OS family,
  Bash/Python major.minor and, with `--from-failure`, the bare OMS verb, exit,
  `failure_code` and repeat count), user text that the outbound scanner or the
  path/hostname/IP checks flag is refused, and it publishes through `gh` only
  with `--yes` or an interactive y; otherwise it prints a prefilled URL.
  Actionable fail-ledger records print the matching `oms report` hint.
- `oms doctor` inventories every provider CLI copy on PATH and vendor
  channel. It runs only the PATH-selected copy; extras and aliases report
  their digest state (matched/unmarked/invalid/unknown) and are never executed.
- Artifact telemetry reports input, cached and output tokens per provider and
  model. agy exposes no usage API, so the panel shows Antigravity's rolling
  seven-day OMS-recorded tokens and calls.
- `oms models` that finds an installed provider's catalog older than seven
  days starts the daily catalog refresh detached, behind the tick stamp and
  lock, so hosts without the hourly trigger stop routing on a stale catalog;
  `--json` reports `catalog_refresh: started` and harness children never start one.
- Deep and frontier read tiers offer Antigravity Argon routes after native
  providers with known weekly quota.
- `oms gc` reclaims aged unreferenced completion objects while other tasks hold
  leases; each live transaction pins the full closure of completion references it holds.
- `oms panel --results --json` carries each call's recorded `base_sha`, so a
  stale write patch can be rebased from the base its worker ran on.
- Opt-in careful collaboration mode: the shared `oms-careful` skill, triggered
  by an explicit request or a project `Collaboration mode: careful` line,
  confirms understanding and plans before multi-file, interface or data changes
  and separates facts from hedged inference with confidence levels. The ML
  experiment template gains confidence, alternative-explanation and
  unverified-assumption fields.
- `oms connect-services --codex-account NAME [--home PATH]` registers another
  entitled Codex account home (default `~/.codex-NAME`, mode 0700) that links
  the main home's shared config, rules, hooks, plugins and skills, keeps its
  own login, records each link in a private ownership receipt, and refuses a
  home not owned by you or writable by others, or an ancestor owned by anyone but
  you or root, or writable by others without the sticky bit (native Windows Python
  refuses registration). `--repair` replaces conflicting links,
  `--remove` unlinks only recorded links, and `oms doctor` reports each
  account.
- Panel dispatch runs a Codex child under the selected account home after a
  launch-time ownership and mode recheck, pins `--continue` to that account,
  overflows once to the next listed account on a capacity failure, and runs
  provider fallback with the parent environment.
- `oms panel --council --lenses LIST` runs one blind zero-round seat per named
  lens (2-12, names up to 32 characters, checked before any call) across the
  workload's routes, with distinct seat identities, artifacts and synthesis
  labels; seat failures count under the provider target.
- `oms decide` asks the OpenAI Decisions API (`gpt-6-luna`) choice, predicate
  or score questions with a dedicated key (`--set-key` stores it in a 0600
  file, never `OPENAI_API_KEY`), a daily input-cost cap
  (`OMS_DECIDE_DAILY_USD`, default 1.00) and a local usage ledger. The API
  origin is pinned, the key file is read through its own descriptor, every
  input is bounded, and key entry fails closed when echo cannot be disabled.
- `oms decide --auto task-classify on|off|status` (default off): when on,
  `oms agent-plan add` without `--role` asks once, before taking the plan
  lock, for a role and workload suggestion that the next-ready hint shows.
  Any failure leaves the add unchanged.
- `oms status --repo PATH --json` reports one repository's task, plan and
  land state for scripts.
- `oms consult --diff` and `--repo-context` attach the working diff or
  repository context to one turn without storing it in the thread.
- `oms thread close --stale` previews the threads `list --stale` reports;
  `--apply` closes them after a locked recheck and never touches a room log.
- `agent-plan amend` changes an unleased ready or blocked task's allowed paths
  or verify under plan and task CAS and records the change; it refuses to
  empty either.
- Problem campaigns can run an opt-in cited consolidator, re-verify a winning
  candidate in a fresh checkout before marking the problem solved, write a
  patch-admit handoff, and report `--status` read-only.
- Claude panel mains get advisory feedback while they work: after 3, 8 and
  every further 8 direct edits, file writes or project runs since their last
  dispatch, a PostToolUse hook names the streak and the delegation command;
  the prompt status line shows the count and `oms panel --metrics` reports it.
  It never blocks. Codex panel mains get the same feedback through a plugin
  PostToolUse row for shell and `apply_patch`, appended after the existing rows
  so their hook trust keys stay unchanged; trust the new row once after
  upgrade. Antigravity mains are not covered yet.
- `oms panel --results` shows, for a task continued over several rounds,
  which files changed since the previous round with per-file line deltas, and
  names a delta it could not compute or skipped as too large.
- `oms cleanup` can discard recognised regenerable trees (virtualenvs,
  `node_modules`, tool caches) after an anchored no-follow scan and a
  metadata-bound proof that binds each link target; a tree with nested Git
  data (including linked objects, refs or HEAD) or special files is kept.

- Read Codex's other rate-limit window into the usage snapshot and strip. (PR #184)
- Guards that cannot evaluate a command still allow it but print one stderr
  diagnostic. (PR #183)
- Panel work-health line gains a stalls segment and reaches the graph view,
  control menu and --health. (PR #182)
- Fail the role-contract lint when a role file has no routing entry or
  documented alias. (PR #181)
- Panel reader keeps its place across resizes, pages without skipping, and
  Summary says what was cut. (PR #180)
- Lint peer-review seat answers for untrackable findings, verdict
  contradiction and missing summary. (PR #179)
- Peer-review findings rules reports per-rule fixed/dismissed counts with a
  demote? suggestion. (PR #177)
- Redact secret-tier lines from output-digest captures before they are stored. (PR #176)
- Record who admitted a local project skill, from where, with which digests,
  and warn in skill-doctor when it later differs. (PR #175)
- Oms panel --dispatch researcher --no-web launches a code-only read belt. (PR #174)
- Artifact-index telemetry --by effort and an effort column under --by role. (PR #172)
- Draw a per-provider usage strip on the board and add oms panel --usage. (PR #171)
- Oms panel board shows one work-health line from records it already keeps. (PR #170)
- Render panel key hints from tables and drop hints whole at narrow widths. (PR #169)
- Panel long views show reading position, hang list wraps, and mark cut text. (PR #166)
- Panel colour follows terminal capability and keeps dim text readable on
  light themes. (PR #165)
- Report role fold candidates and per-role model preference in panel
  --metrics. (PR #163)
- Opt-in council --until-agreement debates to a mechanical agreement or a hard
  cap. (PR #162)
- Record mechanical progress facts and a stall counter on goal-drive cycle
  rows. (PR #161)
- Advise on prompt-cache warmth when continuing or swapping a live session. (PR #160)
- Artifact-index telemetry --waste lists unadmitted, repeated-failed, model-switch,
  injected and stored-output waste from recorded data. (PR #159)
- Report outcome history per role, provider, model and effort in panel
  --metrics. (PR #157)
- Bundled read-only roles launch with read access in `peer-delegate` when no
  access flag is given; `OMS_DELEGATE_ROLE_WRITE=1` keeps the write default. (PR #156)
- Delegate prints the same brief one effort step higher when its verify check
  fails. (PR #155)
- Fail-ledger suggests the advisor on an unresolved conflict or a critical-path
  change. (PR #154)
- Record out-of-scope finding dispositions; `--require-dispositions` or
  `OMS_REVIEW_REQUIRE_DISPOSITIONS=1` makes an incomplete reviewer pass exit 2
  when earlier findings remain open. (PR #153)
- Agent-task --decision takes reason/rejected; session-handoff carries newest
  decisions within a byte cap. (PR #152)
- Peer-ask synthesis carries a mechanical agreement tally of verdict lines. (PR #151)
- Oms panel --recommend maps task kind, risk and size to a tier and effort
  with an escalation hint. (PR #150)
- Peer-delegate --dry-run prints an advisory inline/researcher/worker verdict
  from facts. (PR #149)
- Report each role's tool belt and lint read-only roles against write tools. (PR #148)
- Add read-only agent-role render for provider-native subagent definitions. (PR #147)
- Fill the handoff digest's plan, decisions, changed files and last failure
  from recorded state. (PR #146)
- Peer-delegate prints one stderr quota hint from the target provider's last
  reported window. (PR #145)
- Analysis-worker returns a reproduction or failure class; critic reviews plan
  text only. (PR #144)
- Peer-review advise prints a review depth from risk paths, contract files and
  size. (PR #143)
- Lint delegation briefs and returned results mechanically in peer-delegate. (PR #142)
- Invariants fail when injected prompt prefixes hold per-render values. (PR #141)
- Artifact-index telemetry --by role adds cache-read share and cost per
  admitted result. (PR #140)
- Fail-ledger list --stalls reports advisory loops in recorded failures and
  goal-drive endings. (PR #139)
- Project-doctor --prompts audits shipped prompt text for size, injection
  class and repeated or over-emphasised wording. (PR #138)
- Add a machine-readable role contract with a lint tied to the role files and
  panel routing. (PR #137)
- Give the researcher role a pointer-only return contract instead of a new
  scout role. (PR #136)
- The command guard refuses repeated unbundled remote copies and points to one
  bundled transfer.
- Record which attempt produced each landed commit. (PR #135)
- Add source-aware attachments and editable room input queues. (PR #134)
- Add offline artifact comparisons and source-bound feedback. (PR #133)
- Add hook-conformance scenarios for the registered guards. (PR #132)
- Add immutable study execution and evaluation workflows. (PR #131)
- Add reusable recipes and workspace workflows. (PR #130)
- Agent-task status --json reports a normalized goal lifecycle and refuses
  silent goal replacement. (PR #129)
- Add scoped native session exploration and code forks.
- Oms candidate keeps results from several tools attached to one candidate id. (PR #127)
- Detect repeated Slurm submissions with a request key recorded before sbatch. (PR #126)
- Ci-status suggest maps recorded CI, review and merge facts to suggested next
  commands. (PR #125)
- Add oms panel --sessions, a normalized machine-readable status list per
  session. (PR #124)
- Session-handoff prompt drafts an editable next-session prompt from recorded
  task, plan, journal and finding state. (PR #123)
- Peer-review --since-last reviews only commits added since the last completed
  review, advisory only. (PR #122)
- Add agent-plan ready --json and add --discovered-from with a discovered
  listing. (PR #121)
- Oms doctor --sandbox reports host sandbox facts and warns when a provider
  sandbox setting cannot take effect. (PR #120)
- Oms lease records advisory, expiring intent to edit paths. (PR #119)
- Attention items have a per-room read state that quiets the bell and notifier;
  refreshed rooms retain their read state before hold-state filtering. (PR #111)
- Install-hooks --quick names the protection probe and --check-protection
  gates on it. (PR #92)
- Recall memory for delegated task paths. (PR #117)
- Oms doctor --providers shows what OMS supports per provider and function
  from one checked table. (PR #114)
- Add a five-scenario harness evaluation suite driven by fake providers. (PR #113)
- Data-manifest records where the data came from and why it was split that
  way. (PR #106)
- ML projects get a resume smoke that checks an interrupted run continues
  exactly like an uninterrupted one. (PR #105)
- An experiment run reserves its share of the contract run budget before it
  starts, so concurrent starts cannot all pass. (PR #104)
- Oms run checkpoints reports run directories that pile up checkpoint files.
- ML templates make the training defaults concrete (fixed checkpoint names,
  validation interval, 3 seeds, test split). (PR #101)
- ML templates state the default checkpoint policy (latest + best, atomic
  writes, selection on validation).
- The graph view marks a call that just appeared or changed state with the
  same short-lived mark as the tree.
- Oms state notes provider-native memory locations that exist beside
  .oms/memory. (PR #96)
- `oms doctor --security --json` prints the findings as one structured document,
  preserving info-level findings. (PR #94)
- Artifact-index telemetry leaves resumed-session running totals out of the
  per-route token sums. (PR #93)
- Fail-ledger refuses credential-looking --next/--how notes and show withholds
  stored ones.
- Run capsule hints at --data when manifests exist and records the manifest's
  split policy. (PR #90)
- Run-ledger table prints per-seed-group aggregates paste-ready. (PR #89)
- Run-ledger top counts runs that touched a final split. (PR #88)
- Link capsule inputs to ledger replication. (PR #87)
- Draft intents from pinned source snapshots. (PR #86)
- Land notes prints a release-notes skeleton for a commit range from subjects
  and land receipts. (PR #81)
- Draft-pr comments and merged read a published PR's review comments and merge
  outcome without writing to GitHub.
- A passing autopilot review names the writer and reviewer model families, in
  a line draft-pr accepts.
- Tick status says how many of today's wakes a repo spent and on what.
- Add doctor --mcp pins for MCP server launch shapes. (PR #79)
- Add slurm-lint --preview to show a job script's GPU request against the
  snapshot's limits. (PR #84)
- Experiment sweep plan names each cell of a hyperparameter grid and prints
  the runs for a job script. (PR #75)
- An opt-in project skill lists the molecular data checks to run before
  training or reporting.
- An experiment contract can carry a run budget that summarize reports and a
  further run needs a reason to pass.
- Experiment-board finish records a verdict and a tagged claim lists the
  finished experiments that share a tag.
- Run-reconcile records what a job consumed and usage sums it per experiment.
- A project note can be promoted to global memory or previewed for a checked-in
  document, and recall reads registered clones and points at handoff
  digests.
- Journal show --decisions lists recorded decisions and journal resolve
  records a blocker as resolved.
- Add report-only team baseline check to project-doctor. (PR #78)
- Add content-free install fingerprint and compare to oms status.
- Oms external records version, hash, license, env lock and egress of external
  tools.
- Oms cite keeps per-paper notes and checks DOI and arXiv ids.
- Job-digest --metrics summarizes step, best, slope and NaN from a metrics
  file.
- PROJECT.md can order its criteria in a Roadmap and plan-from-spec can plan
  one milestone. (PR #76)
- A plan proposal says how much of the repository each task's scope covers.
- Agent-plan retro counts what the current plan took more than one try to do.
- Checkpoint create --untracked keeps untracked files, and the command guard
  saves the work before refusing to discard it. (PR #80)
- The command guard records each refusal, and each command a switched-off
  session would have been refused, without the command text.
- A memory note can be scoped to paths and recall --target ranks the notes for
  the paths being worked on.
- OMS_LESSON_CAPTURE queues a correction-shaped sentence of a prompt for
  memory review.
- Agent-memory review lists notes that reached shared memory unread and import
  brings in Markdown memory written elsewhere.
- Point the oms-slurm skill at read-only sshare and sprio for live fair-share. (PR #83)
- Make project-doctor report stored outputs and out-of-order runs in tracked
  notebooks.
- Mark invisible Unicode in quoted provider output with visible U+XXXX tokens. (PR #82)
- Add oms graph project unreferenced to list symbols with no incoming edge. (PR #77)
- Make planner and council prompts check proposals against contract
  invariants.
- Oms deps show prints the version of a third-party package a project pins and
  has installed.
- Graph project search --ranked ranks the symbol blocks a multi-word query is
  about.
- Runtime context --phase composes the pack from a rule table in config/ and
  the manifest names that table.
- The graph recall benchmark keeps a content-free snapshot and compares two of
  them.
- Skill-doctor totals the OMS text every session carries before a task.
- Graph project symbol shows one symbol's definitions, extracted callers and
  tests, inferred edges and unlinked text matches in separate zones.
- The repository is a Claude Code plugin marketplace that offers the enabled
  OMS skills. (PR #71)
- Skill-doctor reports what the installed skill descriptions cost each CLI's
  listing.
- A skill bundle preview lists where to read before importing: scripts, run
  instructions, hidden text, URLs and requested tools.
- Skill-forge outdated asks each imported git bundle's remote whether its
  recorded ref moved.
- `oms doctor --extensions` lists configured MCP servers and plugins without
  running them; it refuses `--mcp`. (PR #56)
- Project-doctor --budget reports the instruction files each provider always
  loads and what they cost.
- Oms slurm-lint checks a job script's preemption handling against the
  snapshot and prints a requeue-safe template. (PR #49)
- Run-reconcile records where and when a job ran, each array task's ending and
  requeues, and waits out a requeued job.
- A plan proposal and plan status show which wave each task falls in. (PR #64)
- Intent draft --kind asks for a bugfix or quick contract shape.
- Discovery gains a spec-gap lens that reports acceptance criteria no source
  implements.
- The spec-interview skill carries an optional design-note form that Decisions
  can reference.
- The planning council is asked for contradictions, missing situations and
  unverifiable criteria before it compares approaches.
- Intent amend changes an adopted contract with a reason, a criteria delta and
  the previous bytes kept. (PR #53)
- Project-doctor --contract checks that what PROJECT.md points at exists and
  lists each criterion's evidence.
- A plan proposal task can name the criteria it covers and the review lists
  the ones no task does.
- Peer-review --gate --security-audit records a separate security verdict when
  the change touches risk paths. (PR #66)
- Reviews carry PROJECT.md's Review rules from the base commit, and findings
  suggest-rules lists repeated dismissal reasons.
- Peer-review --gate --confirm puts single-seat blocking findings to a second
  provider for a label each.
- Ci-status record names a red run's failing jobs and checks, and flaky lists
  commits recorded red then green.
- Gate reviews record where each reported finding points and what became of
  it. (PR #47)
- OMS_GUARD_FAIL_CLOSED registers the command guard with Claude Code's
  onFailure block after proving the CLI validates it. (PR #63)
- The Claude Code pre-tool command guard is on by default and refuses one-step
  destructive commands with a safer spelling. `OMS_COMMAND_GUARD=0` opts out; the
  hook schema advances to 11. (PR #40)
- `oms panel --results --page N` pages past the latest 20 retained tasks, keeps
  the first-page footer unchanged, and points to the Work Journal beyond retained
  rows. (PR #73)
- `oms panel --results --export` writes the reader's text to a new local file. (PR #69)
- Health lists the share of the main's last request input read from the prompt
  cache.
- `OMS_QUOTA_WARN_PCT` warns once when a reported quota window passes the
  person's own line.
- `oms run claims` and `oms run figure` record which run a reported number or
  figure came from. (PR #62)
- `install.sh --plan` and `oms update --plan` list what a run would change and
  write nothing. (PR #61)
- `oms output-digest` runs a command and prints a bounded digest that marks what
  it left out and keeps its newest 50 captures itself; the `oms gc` orphan-file
  sweep leaves that store alone. (PR #60, PR #95)
- Render readable context inspection reports. (PR #46)
- Hooks record how many bytes they injected, context-inspect sums them and one
  transcript's tool results, and the resume block says so after a
  compaction. (PR #58)
- Add work evidence and return briefs. (PR #55)
- `oms journal show --grep` searches recorded work and says where each hit
  opens; it refuses `--since` with `--grep`. (PR #57)
- Agent-memory redact removes recorded text under a tombstone and sources
  lists what each provider keeps. (PR #54)
- Project impact gives one orientation brief for a Git range: tests,
  dependents, co-change partners left out and CODEOWNERS. (PR #52)
- Project map --signatures prints the files ranked for a task as extracted
  signatures inside a byte budget.
- Ci-status triage explains a red run with its failing jobs, a scanned log
  tail and the base comparison. (PR #51)
- Doctor --security reports the permission and sandbox posture of the provider
  CLIs.
- A delegated run warns by name when a provider setting, shell start file or
  git config changed under it.
- OMS_WORKER_SECRET_GUARD denies a Claude worker's Read tool the secret paths
  and starts provider children without the owner's credential variables.
- Data-manifest records the split policy and leakage checks that policy's
  invariant. (PR #50)
- Run-ledger top ranks under a metric contract and by seed group. (PR #44)
- Run capsule --data links a run to its data manifest's fingerprint. (PR #39)
- Run capsules store a JSON or YAML config flattened and run diff names the
  keys that differ.
- Artifact-index telemetry groups reported usage by day, model, provider or
  task within a date range. (PR #42)
- The board marks a call that just appeared or changed state for about three
  seconds. (PR #43)
- `OMS_PANEL_ATTENTION_OSC` writes a terminal notification when attention newly
  waits. (PR #41)
- The usage line and health screen draw a five-cell bar beside each reported
  quota percentage. (PR #38)
- Panel mains launch with their provider's permission prompts bypassed
  (Claude and Antigravity skip permissions, Codex bypasses approvals and
  sandbox); `OMS_PANEL_MAIN_PERMISSIONS=native` keeps the native prompts and
  reaches windows a running tmux server opens.
- Read workers can attach exact quotations that the dispatcher checks against
  the commit they read.
- `oms patch-admit --regression-test` proves a named test fails on the base
  with only the test hunks and passes on the candidate.
- `oms tick schedule` gives an approved autopilot contract its own cadence,
  pause, expiry and coalesced missed runs.

### Changed

- The panel watch PTY test no longer needs Python. Its fake tmux is a shell
  script and the test makes the PTY in Rust; the child takes it as controlling
  terminal itself. The source-distribution suite now refuses an OMS test or
  script that runs the retired interpreter.
- CI is now Linux-only: removed the `macos-latest` Rust and install lifecycle
  jobs (and macOS-only workflow steps) from `.github/workflows/test.yml`,
  keeping `lint`, `rust (ubuntu-24.04)`, `focused`,
  `native (ubuntu-latest, copy)`, and `gate` intact. macOS remains a supported
  runtime and installation host, and `tests/bsd-portability-smoke.sh` remains
  wired in `scripts/check.sh` for GNU/BSD userland verification.
- A panel Overall Main now manages only. Its startup contract and the
  `oms-panel-orchestrator` skill no longer allow "integration and unblocking"
  edits: every repository change goes to a worker or Provider Lead, fixes
  return to their writer with `--continue`, conflicts go to an `integrator`,
  and Main edits only on the user's explicit instruction, recorded in the Room.
  The Provider Lead contract names it a team lead for one assignment and lists
  what returns to Main. `coordination-layers.md` holds the Main, Lead and
  Worker duty table. This is a prompt and skill contract; the Claude Code Main
  write guard under Added refuses edit-tool calls, and nothing else is enforced
  at runtime. Solo sessions without a team still work locally.
- Managed tool upgrades resolve current upstream releases instead of a checked-in
  `tools.lock.json`: Node follows the newest LTS, uv/gh use their latest stable
  GitHub release, npm tools follow `latest`, and Antigravity uses its current-host
  manifest. Other platforms no longer hold up this host. Optional npm provider
  updates have no 14-day delay. Exact user pins remain opt-in, and private release
  observations do not control future version selection.
- Worker orientation builds its graph context pack in a private candidate
  directory, reuses the parent's cache entries by content key and publishes
  with an atomic rename, so a cold pack takes seconds instead of hitting the
  25s bound; a fallback names its reason (`context_fallback: timeout`,
  `invalid` or `empty`) in the artifact header.
- `oms land` takes its install proof from a CI run that executed the full
  selection for exactly the landed SHA: the push run when it was full,
  otherwise a dispatched `test.yml` run, which `--ci-full` requests once
  (bounded, never twice while an earlier request is unreconciled) and a plain
  `--wait` only waits for. A failed, cancelled, pending or unreadable
  dispatched run blocks the install with a resume command, and a full local
  gate remains the alternative (PR #214).
- `oms doctor`'s agy `/skills` probe runs in its own session through
  `run-bounded.py` and reads a file, so a terminal stop or a lingering agy
  child can no longer hang the doctor; ^C stops it cleanly.
- CI runs operator-tools as four parallel shard jobs instead of inside focused
  lane 2 (PR #215).
- Antigravity seats (council extra, deep and frontier tiers) route to Gemini 4
  Carbon high and fall back to Argon when Carbon is not routable.
- Headless autopilot resume, scheduled or not, refuses to start a contract
  whose approval is older than `OMS_TICK_AUTOPILOT_MAX_AGE_DAYS` (default 7,
  0 disables) (PR #211).
- `check.sh --affected` narrows what forces the full selection: a test-only
  change runs its own tests, CHANGELOG.md and CONTRIBUTING.md count as docs,
  and `OMS_AFFECTED_FULL=1` forces the full selection; the selector itself,
  link, repair, hook, guard, permission and sandbox scripts are critical
  (PR #213).

- A needs-judgment notice names its type: a second blocking review is a design
  question to settle with `oms panel --council` before implementing; anything
  else is an authority question, acted on within delegated authority and asked
  of the user only beyond it.
- `oms panel --continue` without `--repo` continues in the attempt's recorded
  execution worktree after checking it is an existing worktree root of the same
  repository, and says which; a missing or invalid record refuses with the
  explicit `--repo` retry.
- The spec interview treats a requirement that a reader without the
  conversation cannot restate with its acceptance check as an open decision.
- Scripts outside the core lifecycle drop Bash 3.2 empty-array guards and `tr`
  lowercasing for their Bash 5 forms.

- One WIP limit of six per main (live write workers plus results awaiting
  decision) refuses new write dispatches and drives the panel warning, replacing
  the review backlog threshold of eight; it is an advisory snapshot check.
  Verifies admitted through the shared slot pool run under `nice -n 10`.
- Planning councils (`plan-from-spec`) use the panel's three-family seat policy
  and run by default under gate review.
- Every Git worktree registry add, remove and prune takes the worker guard's
  registry lock, so a guard scan never sees a half-written registry.
- CI runs the native macOS leg only for core lifecycle portability changes
  (install, update, uninstall, link, doctor, Python runtime, platform, install
  and lock libraries, workflows) and on weekly and manual runs. The affected
  plan's new `python` output keeps the Python 3.11 lane for every changed
  Python file.
- Re-reviews receive the prior findings of every failing seat from the latest
  failing automatic review of the task, including reviews from predecessor
  rooms and reviews whose gate verify failed, within the 3000-byte bound.
- Automatic tier routing reserves Claude Fable for security audits; other roles
  fall back to the remaining families or refuse naming the reservation. Role
  mandates are restated in the roles reference and the verifier contract.
- Councils' synthesized consensus dispatches implementation by default.
- The operator self-check names unregistered execution units.

- The second consecutive blocking review stops automatic fix drafts: the owner
  narrows and re-dispatches, fixes directly, or finalizes rejected.
- `oms panel --council --rounds N` drops later same-family seats, latest first,
  only until seats x rounds fit the 12-call budget, and names the maximum rounds
  when even one seat per family does not fit.
- The macOS native CI lane provisions Bash 5, and the lifecycle smoke runs OMS
  scripts with the interpreter running the test.
- Land gate failures are classified `verifier_failed` instead of unknown.

- Entry points require Bash 5.0 or newer (macOS through Homebrew) and put the
  recorded interpreter first on PATH for the scripts they start; `oms doctor
  --repair` refreshes the record. The Bash 3.2 parse gate (`check-bash32.sh`,
  its `check.sh` stage and CI's stock-Bash step) is retired.
- The panel refresh reads attempts in process instead of starting an
  `oms agent-events list` subprocess (about 470 ms per refresh).
- Operator dispatch-results cases spread across shards by measured cost; the
  slowest CI operator shard drops from about 1600 s to about 950 s.
- Install, provider install, update and repair apply the Antigravity delegate
  permissions (`provider-permissions.sh --apply --profile delegate
  --allow-toolchains`) whenever agy is present, so a new host or a vendor
  settings reset no longer leaves headless agy workers auto-denied.
  `--no-tools` and dry runs stay side-effect free, and
  `OH_MY_SETTING_PEER_PERMISSIONS=0` opts out. Settings are written before
  the ownership record, so an interrupted run never marks a user's own rule
  as OMS-added. `oms peer-delegate` to agy refuses before creating any
  worktree or record when a required rule is missing and names
  `oms provider-permissions --apply --profile delegate`; interactive mode is
  not exempt.
- Independent judgment routes (reviewer, verifier, security-auditor, critic)
  drop candidates from the writer's model family instead of ranking them
  last. When no other family is usable, routing refuses with one line naming
  the judged family and why each other family was unavailable, and the
  automatic review records "review unavailable" with the result left awaiting
  review. An owner `--to` pin to the same family is still allowed and is
  labelled `same-family judge (owner-pinned)` on the result.
- `oms connect-services --account codex:ID` replaces `--codex-account ID`.
  New Codex account homes default to `~/.codex/accounts/<id>/` (missing
  parents are created 0700); registered homes elsewhere keep working and are
  never moved. `--verify` reports whether the main home and every registered
  Codex home are logged in, without a model call.
- A worker guard stop on changed refs now names the refs in its diagnostic:
  a fresh failure capture replaces a stale one, and the ref details go
  through the same 12-line formatter instead of an "unavailable" placeholder.
- Code and test reduction across the work journal, panel view and dispatch,
  state, peer, plan, graph and land paths: dead helpers, unused parameters and
  duplicate test cases are gone (about 1,400 code and 2,400 test lines net)
  with behaviour and receipt validators unchanged.
- The four `docs/MIGRATION-0.x.md` notes are one `docs/MIGRATION.md`, newest
  release first; links and the release-surface guard point at it.
- `oms patch-admit` runs ShellCheck (warning severity) on changed shell files
  when it is installed and records a skip otherwise; source-context codes
  (SC1090, SC1091, SC2034, SC2148, SC2154) are excluded.
- OMS requires Python 3.11 at every entry point and in the managed runtime.
  Interpreter selection ignores exported `python`/`python3` shell functions,
  runs its probes without PYTHONHOME or PYTHONPATH, and validates the launcher
  and fallback interpreter; the guard hooks fail closed without a runtime.
- `oms panel --dispatch ROLE --task-id ID` without `--workload` uses the
  task's stored workload suggestion in both the CLI preflight and the
  dispatch; researcher suggestions stay light, and an unusable suggestion is
  shown as unsure in the ready-task hint.
- Reviewers, verifiers, security auditors and critics of Codex or Claude work
  route to Antigravity first while it is installed, outside daily cooldown and
  below 90% of any recorded weekly quota; the judged provider stays last.
- `oms panel --council` seats Codex, Claude and Antigravity by default and
  refuses to run when any family is missing; `OMS_COUNCIL_ALLOW_PARTIAL=1`
  allows a partial council that names the absent seats.
- Native Windows (Git Bash/MSYS2/Cygwin) is retired. install, update, link,
  `oms` and the Python runtime refuse it before any state write and point to
  WSL2; an override cannot hide the real host identity. The Windows CI job is
  removed, and `oms-windows-final` tags the last release with native Windows
  support for uninstalling existing installs.
- The installer, platform shell and remaining scripts drop their last native
  Windows code paths, and environment knobs with no setter, docs or tests are
  removed with their defaults kept.
- The remaining native Windows branches are gone from the durable writers,
  locks, liveness and deletion paths, the plan, state and check paths, and the
  workflow, panel and peer commands, with their Windows-only tests and the CI
  Windows lanes; behaviour on Linux, WSL2 and macOS is unchanged.
- Codex account selection ranks eligible accounts by fresh measured weekly
  quota for both policies, judging freshness by each reading's own timestamp,
  and a capacity overflow re-picks across the remaining accounts.
- The panel main bootstrap contract shrinks from 12.5KB to 6.1KB and points at
  the harness reference files for tutorials.
- Decisions task classification describes each role choice and tier cost.
- Peer core helpers drop duplicated code paths; shell suites share smoke-env
  assertion helpers.
- Automatic trust-boundary reviews and the architect, critic and advisor roles
  default to the deep tier; frontier is for security-auditor or an explicit
  `--workload frontier`.
- Every headless Codex inference call selects its account through one choke
  point; direct resumes keep the caller's home and explicit targets fall back to it.
- Tier routing skips Codex for write work on hosts whose AppArmor blocks
  unprivileged user namespaces; an explicit Codex write fails fast naming the
  `oms doctor` remedy.
- A finished call delivers one actionable notice under its result id; routine
  worker progress stays in room reads, and hook lines render compactly with
  artifact pointers.
- Account cleanup and `oms doctor` report what they kept: removed and kept
  links, kept receipt rows and the reason.
- The ci-parity quick lane runs the harness suite when uninstall or the account
  helper it calls changes.
- The optional Antigravity council seat resolves its configured Gemini family
  and level to the newest routable catalog generation, or to the one other
  family at that level when the configured family is gone, so a model refresh
  no longer skips it.
- The next-ready hint skips a ready task whose current plan generation already
  has a completed or accepted panel result, and the finalize hint for an
  unclaimed read task names `agent-plan cancel` instead of the unreachable
  `accept-main-research`.
- agy calls use JSON output, so usage and cache tokens reach the artifact
  footer and a print timeout reports truncated.
- tick refreshes installed provider model catalogs older than 7 days at most
  once a day, and `oms models` shows each catalog's age.
- `oms inbox` lists dead-PID delegation markers and an unsealed prior-month
  journal that `oms state` already reported.
- An unknown verify selector names the closest valid sections and smoke tests
  instead of listing every name.
- `oms panel --results` indexes rows once per call instead of rescanning per
  task.
- A failed extra council seat is labelled optional; the required native
  seats alone decide whether the council completed.
- `oms panel --council` without `--task-id` or `--label` derives them from the
  prompt and says so.
- A write dispatch for a plan task without `--scope` declares the task's
  allowed paths as its room scope.
- A `patch-land` rejection names its failed admission gates and report on
  stderr and as the fail-ledger next step.
- Each `oms sync-shared` refusal prints the read-only git command that shows
  why, before its error line.
- `patch-admit` keeps the verify floor when a verify selects only tests the
  patch itself adds, including mixed pytest and node targets.

- Add an advisory-verbs table to the harness runtime-core reference. (PR #173)
- Map remaining OMS integration work. (PR #110)
- README opens with a generated hero image, a quick start and folded installer
  details.
- Point skills at the newer OMS verbs so agents reach for them.
- Add Python 3.11 and scrubber-fixture rules to repo AGENTS.md. (PR #100)
- Allow attribution trailers; name digest and recall verbs in global rules.
- Failing-stage output goes through `oms output-digest` instead of a 64 KiB tail.
  (PR #158)

### Changed

- `oms goal-drive --campaign` runs seat waves through `agent-call`, verifies
  each candidate in a scratch checkout, and stops on a solve, the budget, the
  deadline or a stalled wave; a missing artifact or an older ledger row no
  longer aborts the campaign.
- `oms gc` reclaims aged dispatch logs of finished, settled calls; live,
  unsettled or unproven calls keep theirs, and a file a concurrent transcript
  prune already removed counts as gone rather than as a failed unlink.
- `oms runtime-backend target status|sync` keep a remote checkout at the same
  `~`-relative path and move it only by git over ssh. Sync refuses a dirty,
  diverged or differently branched remote and any untracked or ignored file
  it would overwrite; ssh never prompts, per-repository `core.sshCommand`
  stays in force, and a timeout (status 120 s, sync 1800 s, `--timeout
  10..7200`) kills the whole process group. `target add` now refuses an
  absolute `--workdir`.
- The dispatch scope-overlap warning skips calls the board already shows as
  settled, so admitted or superseded patches stop warning.
- TERMINAL-PANEL documents that council seats follow the `--workload` tiers
  and that `oms land --wait` retries a deferred installation itself.
- Global rules: on servers and clusters agents use the one checkout at the
  local `~`-relative path and move code only through git and the project's
  remote, with no copied trees, alternate checkouts or per-run code
  directories.
- Panel routing reads an optional machine-local
  `~/.config/oh-my-setting/provider-accounts.json` listing several Codex
  accounts (`ordered` or `spread` policy). Tier selection skips an account at
  90% weekly usage or whose model cache omits the requested model, the route
  line names the selected account, and the Codex usage line shows per-account
  readings. This stage records the selection only; children still run under
  the current home. Without the file, routing is unchanged.
- Plan lint and `oms panel --dispatch` share one verify-selector check, so a
  dispatch now also rejects an unknown operator `--case`.
- `oms init` suggests the repository's own test command (`scripts/check.sh`,
  then pytest, npm, make, cargo, go, or a `<your test command>` placeholder)
  read from its files without running anything, and states which features
  need a confirmed `PROJECT.md` or an agent-plan.
- Managed terminal refusals print a fixed failure category on a second line.
- The delegation reference states that worker and admission verify run in a
  fresh tree without untracked `.venv/` or `node_modules/`, and that the
  `oms land` gate clone seeds nothing.
- A council synthesis shares its quote bytes across seats so the whole file
  fits the 64 KiB panel reader; when seats outnumber the budget the later ones
  keep a one-line pointer to their full answer. An oversized synthesis now
  shows a labelled prefix in the panel instead of a blank view.
- A recorded provider error outranks exit 124 on the board and in Results, so a
  usage-limit failure that exits 124 is shown as a provider error, not a
  timeout.
- The panel-workspaces smoke waits for both F5 presses in its binding section
  to return to the origin pane and retries its two must-succeed controls checks
  with their output, fixing a CI-only race.

- `oms agent-plan add` and proposal application warn when a task verify names
  an operator `--section`/`--case` or a smoke `--only` test that does not exist,
  listing valid names; the task is still added, since it may create that test.
  The check parses the test files statically and never runs repository code.
- A `--finalize --landed-commit` refusal for a commit without its own land
  receipt says to pass the full head SHA that `oms land` pushed, and `oms panel
  --accept` prints the matching `Then: oms panel --finalize` line.
- The panel plan hint keeps a recent registered goal whose tasks are all
  closed: it names the goal and suggests `oms agent-plan add` for the next
  task, and `init` only when the goal is complete, instead of reporting no
  active goal (which pushed `init` and a new plan lineage).
- `patch-admit` runs every git call on its admission and floor worktrees
  (apply, ls-tree, show, cat-file, clean) without global/system config,
  fsmonitor or hooks, so a caller's global clean filter never runs on
  candidate bytes; the checkout-hook test checks each call with a git shim
  instead of relying on a filter firing by timing. The gate-1 `apply --check`
  against the user's own repository keeps the user's config.
- `agent-plan finish` accepts a fix-forward land for tasks whose work landed in
  an earlier push that failed CI: the landed range extends back over pushed,
  never-passed lands. A receipt whose gate, push and CI succeeded but whose
  install was deferred is now named as such, with the retry.
- `patch-admit` names, on one stderr note after a passing verify, the affected
  suites (Project Graph selection) that the `--verify` command does not run,
  so a consumer suite no longer fails first at the land gate. Informational:
  the verdict, exit code and receipts are unchanged, and a graph error prints
  nothing.
- An unsafe `panel --finalize --summary-file` (process substitution, symlink
  or hard link) is refused as a summary file with the reason, instead of as
  "panel evidence unavailable or unsafe"; an undecodable regular file keeps its
  own error.
- The write-worker revert check names the operator single-case path
  (`operator-tools-smoke.sh --section S --case NAME`), so proving a new
  operator test fails no longer reruns its whole section.
- The fail-ledger counts a recurrence by distinct commits: a fingerprint retried
  only on one old commit goes stale and retires on TTL instead of staying
  actionable at every session start. Rows without a git head stay actionable.
- `oms panel` shows a task accepted locally with `--accept` as "admitted ·
  awaiting land" and drops it from the review backlog; a different attempt or
  patch digest stays pending.
- Plan-task fallback refusals name their repair: `patch-land --plan-task` on a
  running task names `oms agent-plan review --artifact --patch`, and owner
  finalize names `--plan-task` or `--accept` when the landing is not bound to
  the plan.
- `oms panel --results` reports the stage of a task's latest write round, so a
  passed retry no longer shows the earlier round's failure, and `--accept`
  takes a fresh retry whose failed predecessor it supersedes.
- `oms panel --settle-review --standalone` settles a standalone review attempt
  as accepted when a verified `patch-land` of its exact patch bytes (same task,
  same plan, bytes still on disk) exists; admissions and unverified landings do
  not count, and owner-mode settlement is unchanged.
- `tests/operator-tools-smoke.sh --section NAME --case CASE` runs one
  `# BEGIN`/`# END` marked case of a Python section with the section's
  imports and definitions; `--self-check` fails when a case loads a name the
  kept source does not bind.
- Plain `oms patch-land` still never commits, and now says so: after `LANDED`
  it prints "applied to the working tree (uncommitted); commit it, then: oms
  land --repo REPO" on stderr (not for `oms panel --accept`, which commits).
- The `oms peer-review --gate` verify defaults to a 20m timeout like panel
  dispatch and patch-admit verifies; `OMS_PEER_VERIFY_TIMEOUT` still overrides.
- `--scope` on `oms panel --continue` adds to the inherited scope instead of
  replacing it, and a plan-bound write dispatch with `--scope` declares the
  plan task's allowed paths too, so acceptance no longer refuses the task's
  own files. Plan paths that are not valid scopes, or a union over the scope
  limit, fall back to the explicit scopes with a note.
- `oms land --wait` retries an installation deferred by live delegated workers
  (update exit 76) every 15 seconds, within the `--sibling-wait` budget, and
  logs each wait. Without `--wait`, or once the budget is spent, it keeps the
  deferral record and retry command as before.
- A Claude panel main's `PreToolUse` hook refuses Bash commands that move the
  canonical checkout's index or refs (merge, checkout, commit, stash, reset and
  similar) while that checkout's delegated calls are live; use
  `oms sync-shared` or `oms land --sync-shared` instead. The hook fails open on
  any error and applies only to panel mains. Hooks schema is 7.
- Owner `--finalize --verify` reuses a matching admission pass instead of
  re-running the verifier when the clean landed tree equals the admitted base
  plus the single admitted patch and the report header names the same command.
  Any mismatch runs the verifier as before.
- The resume digest counts unpublished commits by patch-id, so commits that
  reached the default branch under another SHA (regraft, cherry-pick) are no
  longer listed as unpublished. A branch whose only unpublished commits are
  merges is hidden when its merged tree equals the default branch's tree (git
  2.38+ `merge-tree`); a merge that adds content still counts.
- CI focused lane 2 moves six light stages to lane 3, cutting its predicted
  wall time from about 1380s to 1210s.
- Read-only delegate reports no longer append "Repository changed during the
  run" when the only changes are other worktrees' branch refs or remote refs.
  Other soft changes read "the repository moved during the run; findings are
  from <sha>" instead of asking to review a patch. Write calls and strict mode
  are unchanged.
- `oms panel` sizes its board split in cells on tmux older than 3.1, which
  rejects `split-window -l N%` ("create pane failed: -l invalid"). tmux 3.1
  and newer keep percent sizes for detached sessions. `-p` is never used,
  because tmux 3.3 and 3.4 mis-parse it.
- Claude Code mains opened by `oms panel` launch with `--disallowedTools=Agent`
  when the installed CLI lists that option, so delegation goes through
  `oms panel --dispatch` and stays on the board. Ordinary Claude Code sessions,
  workers and other providers are unchanged.
- Claude panel mains, like Codex mains, receive the full control-tower rules on
  their first prompt after startup, compact, clear or resume, then the short
  pointer. Sessions without a panel main attempt are unchanged.
- When a session resumes in a panel room, the resume hook lists up to five
  earlier rooms that were not rolled over, with their last two main messages,
  redacted and capped at 300 bytes. It also counts commits on this branch and
  on other worktree branches that are not yet on the upstream or `origin`
  default branch. Each part has a short deadline and stays silent on failure.
- The terminal panel replaces its main with another installed CLI when the
  main provider's weekly usage reaches 97%. Targets at 90% or more are skipped,
  a 30-minute cooldown applies, and a land in progress blocks the swap. Below
  100% the swap waits for an acknowledged handoff; `OMS_PANEL_AUTO_SWAP=0`
  turns it off.
- `oms update` defers installation while delegated workers are live (exit 76).
  `oms land` keeps successful push and CI evidence, records
  `update.reason: deferred-live-workers` and prints the retry command.
  Auto-update reports the deferral as skipped.
- Automatic gate reviews are told to report every evidenced blocking finding.
  A follow-up gate receives the previous failed gate's screened final-attempt findings,
  bounded to 3000 bytes, and checks which remain blocking.
- `oms panel --accept` treats a `--continue` chain as one candidate: an
  unadmitted earlier round is superseded by the round that continues it.
- Plan-closure hints name `oms panel --accept` then
  `--finalize --landed-commit`, or `oms agent-plan review` then
  `oms patch-land --plan-task`.
- The read-only `scholar` role performs multi-source literature research at
  deep tier, high effort and a 60-minute default wall, with frontier available
  for harder surveys. Runtime guards enforce its research purpose and read
  access; the cheap researcher role keeps its restrictions.
- Write dispatches warn when the shared-plan task's verifier is absent or
  differs from `--verify`, without changing either command or claim rules.
- Scoped panel write workers get a bounded list of graph consumers outside
  their scope in the first prompt, with an instruction to keep them compatible.
- Accepted `oms panel --finalize` without `--evidence` records the unique
  digest-verified admission report of each landed patch and refuses when it is
  missing or ambiguous.
- Panel guidance says shared release bookkeeping stays out of parallel worker
  briefs and the main writes it once per landing batch.
- A smoke test killed by the stage deadline is reported as `INTERRUPTED (stage
  deadline)`; the land ledger names a stage deadline only when the deadline
  marker proves it fired, not for any exit 124.

- Without `scripts/check.sh`, `oms peer-delegate` and gated `oms peer-review`
  print the PROJECT.md verify command as a suggested `--verify` instead of
  guessing a verifier.
- `oms plan-from-spec` names the OMS smoke runner only inside this repository;
  planners in other projects are told to use their own narrowest test selector.
- `oms panel --accept` takes `--allow-verifier-change` and
  `--allow-floor-change REASON` and forwards them to admission.
- Panel-dispatched plan workers record their plan id, so `oms panel --accept`
  matches them instead of calling the candidate ambiguous.
- An oversized MCP JSON tool result is an error that names its size and the
  limit, instead of truncated invalid JSON; `oms_handoffs` returns the newest
  40 handoffs and `oms session-handoff list --limit N` reports the `omitted`
  count.
- The resume hook treats a plan whose tasks are all done or cancelled as
  closed, and says when a land lock is held, possibly by another worktree.
- A failed `oms update` rollback restore continues through the remaining
  targets, keeps the managed snapshot, names it and the failed targets, and no
  longer prints a plain "rollback restored".
- `oms land status` attributes the step and elapsed minutes only to the landing
  whose identity-validated holder record matches the receipt; a lock held by
  another landing or an unknown holder is reported as such.
- `oms agent-plan cancel --all-inactive` cancels every unleased ready or blocked
  task in one write; delegation markers record their access, and a live
  unidentified read-only marker no longer blocks cancellation.
- `oms panel --salvage` of an attempt with nothing to recover reports
  `nothing_to_recover` and exits 0; a timed-out write result advises salvage
  before `--continue`, a timed-out read keeps the `--continue` hint, and an
  unreadable canonical-sync registry fails immediately.
- `oms room list` and `oms room show` with an explicit `--repo` read that
  repository's rooms even when the session inherits another room binding.
- `oms panel --finalize --outcome accepted` no longer requires landed evidence for a
  stopped write attempt whose salvage recorded `nothing_to_recover`, when it has no
  verified patch and its kept worktree is absent or provably clean at its launch base.
- Panel calls record the failover decision (`panel_fallback_decision`) on the
  attempt, and a failed panel call that did not fail over records one
  `panel_fallback_skip` reason, so a missed failover can be diagnosed afterwards.
- `scripts/install-mcp.sh` fails when an MCP add, inspection or remove fails
  instead of reporting success, skips the remove when inspection proves the
  server absent, and prints a fixed diagnostic instead of raw provider output.
- `oms land` records the host 1-minute load before and after the gate and the
  CPU count in its receipt, and a failed gate's fail-ledger summary names them,
  so gate failures under foreign load can be told apart from real ones.
- `oms autopilot` role timeouts default to planner 15m, worker 30m and
  reviewer 20m instead of 5m each, so an implementation-sized worker no longer
  times out in a contract frozen at propose; an explicit `--provider-timeout`
  still sets every role without its own override.
- `oms intent draft` asks the drafter to find existing tests that exercise the
  modules a goal changes and to add bounded consumer checks to the required
  checks, and the plan-from-spec planner describes the admission floor as it
  runs (verification files restored, product changes kept) and picks an
  existing relevant selector instead of a verify that must fail beforehand.
- Portable capsule verify and import refuse any envelope, payload or nested
  field the exporter does not emit, so a digest-valid capsule carrying an
  extra field such as an approval or command no longer imports.
- The autopilot remainder planner sees why the frozen acceptance failed: the
  latest acceptance command, status and a bounded, redacted log tail go into
  the decompose prompt as fenced data, and a parked plan's hints name the
  once-per-contract remainder proposal and `OMS_PLAN_ACCEPT_TIMEOUT`.
- Panel campaign guidance chooses `--review-mode gate` at `oms autopilot
  propose`, where the review mode freezes.
- The panel shows the project's background work below the board: the
  autopilot stage, recent graph runs, this project's tsp queue jobs, and a
  landed commit whose install was skipped, with its recorded reason.
- `oms panel --council` takes a difficulty tier with `--workload`: routine
  seats Sonnet and Terra, the default deep seats Opus, Sol, Sonnet and Terra,
  and frontier seats Opus, Sol, Fable and Astra; the interactive council asks
  for the difficulty.
- Idle panel watchers no longer redraw while reads are pending, and an expired
  claim already checked is reused for one cache interval instead of being
  rechecked on every refresh.
- The free Pi route is write overflow after the native providers in the light
  and routine tiers, so weekly-quota ordering among Codex and Claude applies
  again instead of tier order picking Pi first.
- Automatic review of a docs-only patch uses the routine tier; manual reviewer
  and verifier dispatches default to deep, and trust-boundary changes keep
  frontier.
- `oms panel --continue` routes to the provider that ran the continued write
  attempt, so its native session resumes instead of a fresh worker receiving
  only a summary.
- The panel main's guidance starts independent ready work concurrently and
  waits on each call's notification, instead of reading as one dispatch at a
  time.
- Verify runs share a soft per-user admission pool (`OMS_VERIFY_SLOTS`, default
  a quarter of the CPUs, at least 2), so parallel workers, review gates and
  admission stop stacking suites into timeouts; contention never fails a
  verify and an unusable pool runs unthrottled with one note.
- Read-pass guard warnings that only report remote-ref activity are silent,
  and the worker's soft repository-change warning is one line that still asks
  for review before landing.
- A panel main session is named "oms main · <repo>" so it stands out in
  `/resume`: Claude gets `--name` when its `--help` lists it, Codex gets the
  name as an instruction prefix. An empty, sensitive or unreadable repository
  label falls back to plain "oms main", never the raw directory name.
- CI's affected path selects in `affected_plan` (`check.sh --affected
  --print-affected-mode --ci-output`) and runs the narrow checks in a separate
  `affected_verify` job, so operator-tools starts right after selection instead
  of after the narrow checks. The verify job fails closed when its re-selection
  differs from the published plan, and `gate` requires it for affected plans.
- A panel main's prompt hook now appends the cached project-graph orientation
  once per graph revision and context generation, marked as reference data and
  capped at 4096 UTF-8 bytes. It reads only the cache; refresh remains on the
  panel-start warm path and dispatch preparation.
- `oms autopilot --allow-floor-change REASON` binds immutable owner consent
  at propose time, preserves older receipts as no consent, and forwards the
  exact reason through goal-drive and plan-run to every landing attempt.
  Candidate checks still apply; changing consent requires a fresh contract.
- `oms autopilot abandon` now prints the remaining plan path, a read-only
  `oms agent-plan retire --check` command and the completion, supersession and
  cancellation requirements when unfinished plan work remains. Unreadable
  plans also receive guidance; abandonment still succeeds without editing them.
- A worker-guard stop caused by an index or branch-ref change now says the usual cause is a commit, checkout or fast-forward in the canonical or source-clone main checkout during the run, and points to `oms sync-shared` or a linked worktree. `oms autopilot` defers with exit 75 instead of switching the canonical checkout to its work branch while guarded calls are live, leaving their registry entries untouched.
- The panel main edits directly when the cause is known, the change is local to one or two files and a brief would cost more than the edit, or when a worker has failed the same bounded task twice. It still delegates investigation, multi-file or parallel work, long verification and trust-boundary changes; direct edits use the same review gate and landing path. Release bookkeeping (changelog, version, manifest, inventory) goes to the worker whose change needs it or one documenter per landing batch.
- Tier routes accept exact Pi and OpenCode models. The routine and light tiers try Pi with `openrouter/thinkingmachines/inkling:free` first, while judge roles stay on native routes unless explicitly sent elsewhere. Pi provider errors fall back once to the next tier candidate; the OpenRouter daily free-model cap cools that route until 00:00 UTC. The provider-error scanner documents Pi's status-line exception, and the cap check reads only Pi status lines so answer text cannot cool a route down.
- Explicit `oms install-tools --providers` refresh updates installed optional npm CLIs to their current `latest` release, restoring a local backup on failure. Lifecycle scripts remain enabled; there is no release-age filter.
- `oms panel --metrics` reports retained owner decisions per provider and model through `decisions_by_model`, making each model's acceptance rate visible.
- Any supported CLI (Claude, Codex, Pi, Antigravity) can own the panel main. Ownership follows the recorded main harness and model family. Judge seats prefer a family other than the main's, and an unknown family fails closed. A main swap hands the room over without exiting before validation.
- Pi write workers get Pi's `bash` tool so they can run the checks their brief requires; read workers stay without it. Pi has no sandbox: patch admission governs returned changes and worker guards check afterwards.
- Owner finalize refuses a main that does not own the task's workers. Ownership binds to the claimant participant and the active main, not to the provider name.
- Work stays inside the project. The global rules and the worker preamble say to create project files only in the working checkout, never in sibling or parent directories or project copies, and to put temporary files in session scratch or `TMPDIR` and delete them after use. Delegated workers get `TMPDIR`, `TMP` and `TEMP` under their managed worktree parent. The directory is removed after the run, even when the checkout is kept for salvage, unless the worker replaced the parent directory.
- A continued panel worker records the attempt it continues (`panel_continues`). Once the continuation is admitted, it supersedes the earlier unadmitted round of the same task.
- A panel main with no registered goal is told to register the stated objective or ask once with 2-3 candidates. The previous plan's unfinished tasks appear as re-add suggestions and are never re-added automatically. A registered goal with no tasks gets its own sentence.
- Free third-party tier routes (Pi with OpenRouter free models) are marked `public_only`. They serve only a repository whose GitHub visibility `gh` verifies as public on each routing decision (only a not-public answer is cached, for 10 minutes), or one that opts in with `OMS_PANEL_PUBLIC_ROUTE_OPT_IN`. An unknown answer falls back to native routes. The visibility cache never stores an origin URL that fails normalization, and an explicit `--to pi --model M` skips the check.
- A carried prior finding that the outbound scan flags is replaced by an omission line naming its artifact. Before this, quoted reviewer text could block every later `--continue` or `--task-id` dispatch for that task.

### Fixed

- Reinstall and incoming OMS updates preserve saved capability profiles, provider
  choice and allow-missing policy. Ad-hoc tool installs no longer overwrite them,
  custom receipt paths survive the incoming cwd change, and invalid receipt
  locations cannot expand refresh to every tool. Updated installers leave tool
  work to the post-commit phase, which `--no-tools`/rollback skip. Node is
  installed before npm-based providers even when explicitly listed last.
  An existing Node with missing or broken npm no longer skips dependency
  preparation. Working npm in a separate prefix is reused, and repairing npm
  preserves an already suitable or newer Node.
- Generated cron/systemd jobs retain the installation and Cargo/Rustup paths, so
  scheduled updates can build with a minimal host PATH without freezing an old
  toolchain override. Check-only mode and legacy generated units remain supported.
- Vendor Antigravity refresh retires a validated ownership sidecar before the
  updater changes the binary; unrelated transaction rollback cannot resurrect
  the stale checksum. Version-probe failure preserves the sidecar, which is
  revalidated immediately before handoff. Modified or unsafe markers still block
  execution.
- Model routability and panel routing use the complete catalog, including models
  beyond the 20-entry display preview. Legacy preview-only catalogs still work.
- Native and shell OMS installation/update builds remove inherited
  `RUSTUP_TOOLCHAIN` from the Cargo child, use the incoming checkout's Rust
  toolchain and can fetch missing locked dependencies. The caller's environment
  and explicit Cargo offline choice remain intact. Fresh installs follow
  `edge`; fallback and runtime edge apply retain branch tracking instead of
  accidentally pinning a commit. Missing release configuration no longer
  invents an old stable promotion. Doctor and fingerprints describe observed
  tool releases without treating them as default pins or installation proof.
- Installation docs describe the actual update order: doctor runs before the
  core commit and tool refresh follows it, without a second general integration
  audit. Obsolete claims about offline npm installation were removed.
- Affected-mode planning skips maintenance registration and native builds.
  `install.sh --plan` also refuses to auto-build a missing native payload,
  preserving its write-free preview contract when Cargo can fetch dependencies.
- CI jobs run on `ubuntu-24.04` instead of `ubuntu-latest`: the rollout of
  the Ubuntu 26.04 runner image failed `core/room-protocol`, `draft-pr` and
  `runtime-core` on every branch while the same commits passed on 24.04 and
  locally. The native lifecycle matrix keeps `ubuntu-latest`.
- Managed landing captures default to 2048 entries (was 256). The 30-day GC
  age held about 450 ordinary landings, so admission was refused with 85% of
  the byte budget free; the 128 MiB byte cap still bounds disk use.
- Plan completion accepts a main that swapped provider after its room rolled
  over: each room is checked against the swap chain at that point instead of
  the final provider.
- A refresh that removes the selected inbox row moves the cursor to a nearby
  row, and the next Enter asks again instead of opening a different row.
- The launch context's unsettled lineage list drops tasks its owner already
  decided and gives each task one slot, newest attempt first.

- The Debate tab treats a seat's newest round as the union of answer and
  non-answer rounds. A failure after an earlier answer now shows as that round's
  non-answer, with the older answer labelled "earlier valid answer, round N".
- An Antigravity turn error is classified from the error before the 240-character
  display cut. Only confirmed limit, interrupt and idle phrases become
  `max_tokens` or `stream_truncated`; any other cause is `turn_failed`.
- Native panel readers refuse hard-linked transcript files and linked subagent
  folders, and revalidate a cached main transcript.
  Every lookup of a cached Claude main transcript checks the passed home's project
  folders again, both for uniqueness and for file safety. A session that appears
  in two folders, or a scan that hit its cap, reads nothing.
- `oms runtime context-inspect` (PR #22) rejects two kinds of impossible manifest:
  a truncated source whose retained bytes and marker cannot fit its payload, and
  a truncated required source that is missing from `truncated_required`.
- Task Detail shows a blocked reason up to 500 characters instead of cutting
  it at 240.
- CONTRIBUTING.md states the Bash 5 floor. Only `install.sh`'s prelude stays
  Bash 3.2-parseable.
- Panel footers show `? Keys` beside `F12 Keys` and draw key names in a
  brighter hint colour; the F12 key summary lists the chat-window keys.
- A Claude session ID found under two project folders is ambiguous, so the
  panel reads neither transcript.
- The Python syntax gate rejects code nested deeper than the Python 3.11
  limit of 20 blocks on newer interpreters too; one operator test that broke
  the 3.11 CI jobs now uses `ExitStack`.
- Pi seats record their final stop reason, so a seat cut off at its output
  limit reads as truncated rather than answered, and a heading-only answer
  reads as empty.
- Antigravity turns that end in an error keep their status, finished reason and
  error text with one stop-reason line; an interrupted stream or idle timeout
  classifies as `provider_down`, while the output-limit cut-off stays a
  truncation.
- The doctor model-capability test waits for its detached catalog refresh
  before cleanup, the dispatch results test stays under Python 3.11's nesting
  limit, update fixtures ship `oms-common.sh`, the tick resume fixture detaches
  at a branch another worktree holds, and the lifecycle guard-scan fault
  targets the fourth registry lock.
- Codex and Antigravity hook launchers, the `oms` entry and `uninstall.sh`
  run their children under the recorded Bash 5 when the first `bash` on PATH
  is 3.2 (macOS), instead of exiting silently at the Bash 5 floor guard; a
  standalone copy of `uninstall.sh` still runs its safety guards first.
- The pre-push hook skips the full gate for a push that only deletes branches.
- The Antigravity plugin installer rewrites exact copies of the selected
  runtime's launchers left by the retired native-Windows template, so updating
  a host installed before that change no longer fails with "managed Python
  launcher is invalid" and rolls back; other launcher bytes still fail closed.
- The worker guard relieves a live `patch-admit` worktree that registers
  between its baseline scan and receipt capture, when its live admit marker
  proves it, instead of stopping the worker on hard Git metadata; dead or
  malformed markers still stop it.
- The review read guard accepts validated source-side kept-sibling and
  sibling-cleanup changes outside strict mode, as the worker guard does;
  strict mode and gitdir, commondir, config or forged-receipt changes are
  still rejected.
- `oms land` and `oms sync-shared` cleanliness probes skip optional index
  locks, and the land intake fetch takes only the target branch, without
  tags, submodules, automatic maintenance or commit-graph writes, so a
  running land no longer trips concurrent read-only review guards.
- `oms update` and the install step of `oms land` defer (exit 76) while panel
  calls are registered in the install checkout, the current checkout or a
  checkout the land names (its repository, state root, receipt handoff and
  sync target), so an install no longer swaps code under live workers. A
  symlinked or unreadable call registry also defers; a malformed entry is
  named with how to clear it.
- The managed Python launcher bakes its physical runtime root, runs through
  `/bin/bash` and reads its markers with shell builtins, so a symlinked
  launcher, `CDPATH` or a shadowed `sed` on PATH can no longer break or
  redirect it.
- Default-channel agy follows its vendor's self-updates after a lock-verified
  bootstrap instead of refusing changed bytes: fresh installs keep no
  ownership digest, refresh retires a legacy sidecar (with a warning when the
  bytes changed) only under physical `~/.local` and `~/.local/bin`, and doctor
  warns once instead of skipping probes. An explicit tool lock keeps strict
  digest checks.
- Tests that copy or link the host interpreter resolve the real executable
  when a managed-runtime launcher leads PATH, so land gates pass under the
  dispatcher's runtime activation.
- Landing capture gc no longer stalls on `.oms/plan` siblings that are not
  task plans (proposals, discovery and candidate reports, autopilot run
  records); task-shaped or explicitly named plans still pin captures.
- A peer call stopped by HUP, INT or TERM removes its own pid-stamped
  Antigravity read trees after its provider jobs are reaped, instead of
  leaking `oh-my-setting-agy-read.*` directories.
- Managed landing captures drain per generation: an unreferenced capture is
  reclaimed even while unrelated workers run, only tasks in an active lease
  state (claimed, running, review, landing) pin their captures, and the quota
  refusal names count and byte usage.
- The pre-push hook skips the full gate for a push that only publishes tags
  pointing at commits already on the remote, so `git push --tags` after a land
  no longer reruns the gate; a malformed update record still runs it.
- `check.sh --parallel` stops launching lanes after the first failure and
  names the lanes it did not run, instead of finishing the whole gate.
- `oms land` retries a transient remote fetch failure up to three times before
  it gives up, and says each retry.
- The worker source guard no longer stops a running worker when another dispatch
  adds or removes an OMS-managed sibling worktree: a new live managed sibling is
  validated between two repository fingerprints and treated as benign, kept
  siblings still report the soft `kept-sibling` result, and refs, HEAD, index,
  config or unmanaged worktree changes still stop the worker.
- `oms doctor` parses again under macOS's stock Bash 3.2: the provider-copy
  inventory program moved out of a heredoc nested in `$(...)`, whose quotes
  Bash 3.2 misread, failing native macOS lifecycle CI.
- Antigravity usage counts cache reads even though agy reports no cache writes,
  and the pinned agy seven-day line shows input, cached and output tokens separately.
- The compact panel main contract names `oms panel --dispatch` and the
  explicit cross-provider routes again.
- The Antigravity print timeout follows `OMS_PEER_TIMEOUT` when no explicit
  print timeout is set, so a raised delegate wall no longer ends agy turns at 30m.
- A write call whose provider reported failure still gets the automatic review
  when its patch applies, its verify exited 0 and no guard, authority, timeout
  or cancel stop occurred.
- The outbound scanner flags private-root paths inside shell parameter defaults.
- The Antigravity seven-day reading counts a row written this instant.
- Smoke fixtures ignore the host's AppArmor user-namespace restriction, and the
  dispatch-results section isolates HOME, so host state no longer fails CI or
  steers routing assertions.
- Antigravity read seats build their trees under the validated delegate root
  that the worker and review guards recognise, so a read seat no longer stops a
  concurrent write worker; a linked or invalid root falls back to TMPDIR.
- Fixture suites resolve `XDG_CONFIG_HOME` to a private empty directory unless
  `check.sh` already isolated it, so a provider account registered on the host
  no longer changes verify results.
- Codex writes on userns-blocked hosts are refused before any plan, room or
  worktree mutation for explicit routes, and write fallbacks skip Codex there.
- Antigravity prompts above the argv limit travel in a staged file under the
  caller's own run directory, so large reviews no longer exit 2. An interrupted
  delegation, ask or council review leaves no staged prompt behind.
- Worker and review guards no longer abort when another OMS call registers a
  managed sibling worktree mid-run: its admin entries are accepted only through
  receipts bound to a digest the parent took before the provider started, and
  linked, special or malformed receipts are refused.
- `oms panel --continue` reuses the provider, model and effort of an attempt
  that chose them explicitly (`--to/--model`, `--reasoning-effort`) instead of
  re-selecting by tier; `--to` or `--model` on the continue chooses the route
  afresh, `--reasoning-effort` overrides the effort, and `--workload` returns
  it to tier selection.
- `oms agent-plan finish` and owner `--finalize --landed-commit` accept a land
  whose gate, push and CI passed while installation is deferred for live
  workers, so dependent tasks no longer wait on an install that other running
  workers keep postponing.
- `oms agent-plan add` refuses a repeated `--allowed`, `--depends` or
  `--forbidden` instead of silently keeping only the last list.
- `patch-admit`, `patch-land` and `tick` strip a carriage return from values
  read back from `python3`, so Windows Git Bash compares them correctly.
- A first, still-retryable automatic-review launch failure no longer sends the
  "manual review is needed" mail; it is sent once no retry remains.
- `oms scratch-worktree --help` names `oms cleanup --apply` as the residue
  remover instead of doctor/gc.
- `scripts/check.sh` and `tests/lib/smoke-env.sh` unset `OMS_PEER_TIMEOUT`,
  `OMS_PEER_PRINT_TIMEOUT`, `OMS_WORKER_GUARD_STRICT` and
  `OMS_WORKER_GUARD_OFF`, so a gate run under autopilot acceptance no longer
  inherits its seat wall or strict worker guard.
- The env-secret scanner no longer treats `GIT_CONFIG_KEY_<n>` variables as
  secret holders. Their values are git config key names such as the
  `core.hooksPath` hooks guard, which made admission refuse any line
  containing that key. A key value containing `@` (URL-subsection userinfo)
  still counts; `GIT_CONFIG_VALUE_<n>` handling is unchanged.
- Update fixtures copy `scripts/lib/harness-residue.sh`, and the early
  failover fixture sets a panel role, matching role validation on every panel
  dispatch.
- Verifier budgets use the same positive, finite, at-most-24h validation on
  native and Python timeout backends, so zero no longer disables GNU timeout.
  Empty values retain caller defaults; valid fractional overrides and the
  10m standalone / 20m panel and admission defaults are preserved.
- Panel-observed write attempts record their plan lease, so `oms panel
  --accept` matches real panel workers instead of refusing every candidate.
- A panel call whose provider exits cleanly waits up to 30s for the subreaper
  supervisor's exhaustion receipt instead of ending "settlement pending" with
  status 1, a skipped review gate and reserved scope.
- A stage-deadline stop waits up to 5s for the descendants it killed to
  disappear before `check.sh` exits.
- A parallel autopilot batch no longer parks with `batch contract changed`
  after a task that edits an acceptance file lands with verifier-change
  consent: the batch binds the project contract with acceptance-manifest
  paths only, since acceptance itself checks the file hashes and a consented
  finish refreezes them.
- An accepted finalize no longer refuses a task whose first write round failed
  (for example on a provider capacity error) and was redone by a fresh
  dispatch: the failed round counts as superseded when the landed retry has the
  same task, purpose and every entry of its declared scope.
- `oms panel` prints in-process errors up to 1000 characters, so the recovery
  step at the end of a refusal is no longer cut off, and the already-salvaged
  `--continue` refusal leads with the fresh-dispatch action.
- Panel queue rows show a tsp job only when its recorded socket and command
  match the live queue, so a reused tsp id no longer inherits another
  project's label.
- `oms intent draft` drops the provider usage footer, and `intent adopt`
  accepts backticked check files and refuses a Scope autopilot cannot use.
- The patch-admit verifier refusal says changed shell, Python and JSON files
  are already parsed by its syntax gate.
- The worker guard no longer stops write workers when the main fast-forwards
  its own `oms/*` branch in a scratch worktree and then detaches it; the
  move counts as foreign only when that checkout's reflogs explain it.
- A continuation can verify with `--only` smoke test names that its carried
  verified patch adds.
- Automatic graph context packs drop entries carrying absolute paths or
  secret-shaped text instead of refusing the whole pack, and a refused pack
  names the field and kind without echoing the value.
- Provider health accepts an Antigravity plugin-list row without a version
  (GitHub issue #9), so a built-in plugin no longer breaks the oh-my-setting
  plugin check.
- `oms patch-land` exits 75 while the landing lock is held, like `oms land`, so
  plan-run treats it as retryable.
- Pi workers report token usage through the shared usage envelope, Pi's JSON
  error results exit nonzero, and the OpenRouter daily-cap message puts that
  free model in daily cooldown.
- Docs match code for the panel's non-repository exit (3) and patch-land's
  lock exit.
- A continued round that passes no longer leaves the task's results row at
  "retry implement" because an earlier round in the same continuation chain
  failed; independent failed calls still count.
- The land CI scope query treats a skipped `affected checks` job as optional, like `operator-tools (affected)`, so a full CI selection proves full scope and install is no longer blocked as ci-scope-unknown.
- Reattaching to a panel whose main has ended opens a main again; when none can open, the control view shows the reason, and a main whose startup fails waits for Enter so its error stays visible.
- `oms panel --finalize` waits only for review read passes running in its own execution checkout (or with no recorded checkout), so reviews in other checkouts no longer defer finalize with exit 75 indefinitely.
- When a write worker's primary provider failed and the provider fallback
  answered, `oms panel --results` and continuation summaries show the
  fallback's final answer from the attempt sidecars instead of the primary's
  error text. The recorded artifact digest is still verified first; sidecars
  are read bounded, confined to `.oms/artifacts` and never through symlinks,
  and malformed attempt records leave the answer unavailable.
- After a transient upstream 429 on a free Pi model, panel routing skips that
  model for 20 minutes when another provider serves the tier, instead of
  sending the next worker into the same limit. Pi alone still serves; the
  daily cap is unchanged.
- A write worker's in-run guard judges sibling worktrees against the
  caller's temp directory, as its snapshot did, instead of the worker's private
  TMPDIR. Before this, every `oms patch-land` admit or land worktree under the
  temp directory looked foreign mid-run and stopped each running write worker.
  A guard stop is no longer mislabelled as an owner-authority violation.
- A hard `gitmeta` worker or read guard stop now prints `gitmeta classifiers:`
  with each classifier's yes/no decision, and lists every capture's changed slots by
  label, so a refusal during concurrent worker lifecycles can be attributed.
- A read-only `worker --purpose investigate` dispatch is no longer routed to Pi
  while another provider serves the tier after the catalog and quota checks: Pi
  read workers have no shell, so they cannot run git or tests. Pi alone still serves.
- A room segment that rolled over to a successor no longer counts as an open
  stale thread in `oms thread list --stale`, thread stats or the inbox.
- An owner `oms panel --finalize` resolves the task's earlier failed artifact
  outcomes through `artifact-index resolve`, so decided tasks no longer keep
  the inbox `unresolved-artifacts` P1 count growing.
- Accepted panel finalize reads delegate and landed patches up to the 16 MiB
  landing-capture ceiling instead of the 1 MiB evidence ceiling, so a task
  whose patch exceeds 1 MiB can be accepted and still gets the check that the
  landing is present in the verifier checkout.
  Plan acceptance, plan completion and delegate patch readers use the same
  16 MiB ceiling (they were 1, 8 and 4 MiB).
- The accepted-finalize check that a landed patch is present in the verifier
  checkout reads `.oms/landing-patches/` publications through the landing
  capture reader. They are hard links, so the generic reader refused every real
  landing, the check never ran and finalize printed a stray `error:` line.
- A standalone gated reviewer whose seat answers `GATE: fail` now notifies the
  main that the review gate failed, instead of the "failed or is inconclusive"
  text a crashed or verdict-less review gets.
- A passing `oms land` gate resolves its gate command's fail-ledger entry, as
  the post-command pass hook does for commands run in the agent's shell, when
  the passing commit contains the newest failed one. Session starts stop
  listing an already-fixed land failure as actionable.
- `oms panel --continue` after a worktree-missing `--salvage` recovered from the indexed patch now says the work was already salvaged and names the patch, instead of repeating "run --salvage".
- Accepted panel finalization refuses to verify a checkout where a matching landed patch still applies cleanly, directing the owner to the checkout containing the landing.
- A consumed main-swap release can no longer be replayed. An identical retry is a no-op, and any other event naming a consumed or superseded main attempt is refused, so a replay cannot clear the successor main's binding.
- Explicit standalone review settlement now selects workers whose parent attempt record was compacted away, so already-orphaned review workers can be closed. Lifecycle compaction also keeps a terminal attempt while a retained attempt names it as parent, preventing a compacted main from orphaning its review workers.
- Room-bound standalone review workers with no parent main settle once their exit is proven by the index and their launch record
  shows the call finished. Without a launch record they settle on exit proof plus age; any read error leaves them pending.
- A delegate worker's temporary directory is created mode 0700. Under umask 0002 it was group-writable, so operator suites
  run inside the worker refused it as an unsafe dispatch state ancestor.
- `oms patch-land --patch` resolves a repository-relative path against the state repository when it does not exist from the
  current directory, so the panel's `Next step: oms patch-land --repo R --patch .oms/...` hint works from any directory.
- The next action for a timed-out panel worker no longer mentions a revision-round cap and owner override that do not exist.

- Keep panel rows readable at 40 columns with CJK, emoji and joiner text. (PR #168)
- Draw board rows so waits on the owner lead, counts match, and empty boards
  hint. (PR #167)
- Repaint only differing rows in one write when the panel frame grows or
  shrinks. (PR #164)
- The handoff digest lists stamped decisions once, in the capped decision log.
- Preserve independent session ownership and repository scope. (PR #128)
- Pin research claims to capsule snapshots. (PR #116)
- Guard main swap input ownership. (PR #115)
- The idle-main wake types only into the pane owner it verified and records a
  refused send as a skip. (PR #112)
- Bind evidence to full criterion statements. (PR #109)
- Bind findings to verified review scope. (PR #107)
- Residue cleanup removes a crashed write run's disposable tmp after proving
  its ignored files.
- `oms recall --all-repos` reads query words that follow the flag under Python 3.11. (PR #68)
- Compare context selection policy digests. (PR #85)
- Install, repair and remove recognise a fail-closed guard row whose checkout
  moved; a failed `onFailure` probe downgrades it. Hook audit checks every
  registration, and a launcher-form row counts as dead only when its root is
  not an OMS checkout and its launcher is gone.
- The Slurm template waits for its child after a second signal, reconcile
  keeps a reused job id apart from a requeue, `slurm-lint` treats `--time=0`
  as unlimited, and time splits compare parsed UTC timestamps.
- `oms doctor --security` writes its state exclusively and reports skipped
  profiles; review findings lock transitions and need a later receipt.
- `oms run-ledger top` keeps the latest rerun of each seed and hashes only
  regular eval files inside the ledger's repository.
- Agent-memory redact refuses symlinked sources and `--file`, and finishes
  derived cleanup on retry.
- `oms intent amend` stages its writes and receipt, refuses child sessions,
  checks its binding before gates and withdraws its receipt when PROJECT.md
  cannot be replaced.
- `oms ci-status` triage scans raw CI text before display, bounds the log read
  to its newest 2 MiB and reports an unfinished run as unknown.
- Fail-ledger advisor hints read no Git state when repository config would run
  a program.

### Removed

- `oms decide` (OpenAI Responses decision records) and the OpenTelemetry
  GenAI field map with its lint are removed: no front-door caller used them.
- `oms study` and its suite/run workflow are removed. They were a second
  experiment schema beside run capsules and experiment-board. Stored
  `.oms/studies` files stay as plain files, and `oms artifact-view` keeps
  reading the `oms-study-results` format that capsules and remote views use.
- Knobs and flags no caller reached: `oms plan-run --claimed-lease`,
  `oms apply-project-template --private`, `oms advise --no-role`,
  `oms panel --retry-delivery --result-id`, and the `OMS_DOCTOR_MAX_SCAN`,
  `OMS_USAGE_TTL`, `OMS_CODEX_NOTIFY_MIN_SEC` and `OMS_DEBUG` variables.
- `oms goal-drive --max-parallel-tasks` and `oms autopilot --max-parallel-tasks`
  batch mode: panel dispatch is the parallel execution engine. The option is
  rejected as unknown; a legacy `max_parallel_tasks` field in stored autopilot
  records is ignored with a notice.
- Automatic task classification (`oms decide --auto task-classify`, the
  `oms agent-plan add` request and the dispatch workload suggestion): it changed
  no route in the recorded tasks and could delay each plan add. `oms decide`
  itself is unchanged; stored `role_suggestion` fields are ignored.
- The direct-work nag hook and its `direct_work` metric; the Claude hook schema
  moves to 10 so `--repair` removes the old registration.

- Dead native-Windows branches and helpers in the peer shell, Python hooks,
  landing and panel Python.
- Removed the unused `otel-export`, `open-in`, `support-bundle`, and `semantic-eval` commands.

### Added

- `oms goal-drive --campaign FILE [--dry-run]` starts a problem campaign: it
  validates a strict manifest (problem and checker digests, base commit,
  approach groups with exact routes, lifetime call, concurrency, deadline and
  wave caps), keeps digest-bound state under `.oms/plan/campaigns/<id>/`, and
  holds a locked reserve/settle budget ledger whose limits come from the saved
  manifest. Waves are not implemented yet, so a non-dry run stops with exit 2.
- `oms panel --council` adds an installed Antigravity read seat from
  `council.extra` in the routing policy when the 12-call budget permits; a
  missing or unavailable seat is skipped with a stderr note.

- `oms runtime backend target add|list|remove` keeps local SSH target
  metadata (alias and absolute workdir only) in `.oms/runtime/targets.json`,
  never in capsules. `backend check remote --target NAME` is an offline report
  (not ready, isolation unenforced, no connection); `backend run --target` is
  refused until SSH execution exists; `--target` and `--adapter` are mutually
  exclusive; harness children may only list targets.
- Panel control `d` (Drive goal) sends the shared plan goal, with `oms agent-plan accept` as the acceptance check, to the Claude main as a Claude Code `/goal` after a confirmation, or starts a Claude main with it; it refuses without an active plan goal, on a finished plan, and for non-Claude mains.
- `oms` in a terminal opens a control panel: the native Claude Code or Codex
  conversation keeps its pane beside a read-only OMS sidebar (connected tree,
  card graph or compact list) of joined mains and their advisor, reviewer and
  worker calls, with clicks and keys that navigate without starting a model
  turn. `oms panel --dispatch ROLE` (worker, researcher, advisor, reviewer and
  the bundled strategies such as builder, verifier or security-auditor) routes
  a bounded task by capability tier (light, routine, deep, frontier), taking the
  first installed Claude or Codex candidate of the tier, through the existing
  peer front doors;
  `--council` runs the four-seat, two-family debate. `--finalize` records the
  owner's outcome as an immutable indexed result, and `accepted` requires a
  passing `--verify`, hashed `--evidence` and landed patches for every write
  worker. `--results` reads them back, `--notify` delivers the summary to the
  fixed Codex app receiver with a separate receipt, and `--retry-delivery`
  never resends a persisted revision. Additional registered CLIs are listed with
  `--providers` and reached only by an explicit `--dispatch --to`.
- `oms room` adds task-scoped work rooms on the existing thread log:
  participants join with a declared role and scope, send addressed questions,
  answers and notes, and read and acknowledge them with a cursor. `publish`
  delivers a room snapshot to an explicitly enrolled Codex app or Claude Code
  session with its own receipts. A declared scope is not a write grant, and
  acknowledgment is not approval.

- Experiment contracts take an optional noise band, the noise-adjusted
  floor of RRSI (Regularized Recursive Self-Improvement of Agent Harnesses,
  arXiv 2609.24972): `success.noise_band` is either a fixed `delta` or `z`
  standard errors of the repeated baseline seeds, and a gain must clear the
  larger of it and `min_improvement`. With too few seeds to estimate the band
  the verdict stays inconclusive. Contracts without the field keep their
  digest and verdicts. The OMS improvement-round skill adds RRSI's selection
  discipline: measure the band before judging, pay for added cost with gain,
  split winning bundles, confirm outside the tuned fixture, record rejected
  hypotheses, and treat unused mechanisms as removal candidates.

- The Claude settings installer pins Claude Opus 5.5 to `high` effort under
  `modelSettings` when no value is set. Opus 5.5 defaults to `medium` and
  thinks more per level than Opus 5, so a top-level `xhigh` would otherwise
  carry over. A user value wins, and uninstall removes only a value still
  equal to the default.
- Waiting costs model turns, not shell polls: `oms job-digest --wait` gains
  `--wait-timeout` (exit 124, job pending and untouched) and `--max-bytes`
  (whole-line cap that states what it dropped), and reports a repeating
  scheduler error once plus a total. The Slurm skill now makes one bounded
  call instead of telling the agent to poll `squeue`; common rules and a new
  on-demand `efficient-waiting` reference separate timeouts from outcomes.
- The Codex plugin installer manages usage-efficiency keys it can evidence: a
  longer background-terminal wait ceiling and, only where `multi_agent_v2` is
  already enabled as a table, its wait floors. User values are preserved, no
  feature is enabled, keys the installed Codex cannot load are rolled back,
  and `oms doctor` reports the state. Quota savings are not measured.
- The reverse direction: a finished Codex turn shows an OS notification from
  the terminal running Claude Code. The Codex installer manages a `notify`
  entry (its own marked block; a user's `notify` is preserved, remove is
  byte-symmetric) that writes one OSC 9 escape to the tmux client showing a
  Claude pane in that project, else the most recent client. Guardian and
  exec threads, harness children and the Claude notification chat stay
  quiet; `OMS_TERMINAL_NOTIFY=0` disables, `OMS_TERMINAL_NOTIFY_OSC=777`
  switches the escape. The terminal app must honor OSC 9; not installed on
  Windows.
- A finished Claude Code turn raises the Codex desktop app's own
  notification, in every project: the Stop hook runs one `cat` of a message
  file through `thread/shellCommand` on the local app-server control socket,
  so no model is called. All notifications go to one reused "Claude 알림"
  chat (`$XDG_STATE_HOME/oh-my-setting/codex-notify.json`; a deleted chat is
  skipped, never replaced), with hooks disabled for that chat. The app
  notifies only for a chat it has open once. Turns shorter than
  `OMS_CODEX_NOTIFY_MIN_SEC` (default 30) stay quiet; `OMS_CODEX_NOTIFY=0`
  disables. Codex-app only; terminal Claude gets no popup.
- Claude Code and Codex relay turn completions to each other, shown once per
  session as `[oms relay]` at the other CLI's next prompt or session start.
  Claude's Stop hook writes the redacted tail of its final answer, branch and
  HEAD to `.oms/hooks/relay/claude.json`; Codex fires no Stop hook, so the
  Claude side reads the newest `task_complete` from Codex rollouts for the
  repo, skipping guardian/reviewer threads and headless `exec` runs. Harness
  children stay silent; `OMS_RELAY=0` disables, `OMS_RELAY_MAX_AGE_SEC`
  (default 86400) and `OMS_RELAY_BYTES` (default 800) bound it.

- OMS routes Claude only through Fable 5.1 and Opus 5.5: the price seed names
  the exact ids `claude-fable-5-1 claude-opus-5-5` instead of the floating
  `fable opus sonnet` aliases, so routine workers run Opus instead of Sonnet
  and a new release waits for the seed to move. Explicitly named models and
  Claude Code's own default model (today `claude-opus-5-5[1m]`) are untouched.
- When a Claude safeguard flags a message (the broad biology filter shared by
  Fable 5.1 and Opus 5.5), the retry chain now ends on `claude-opus-5`, a
  floor that is never a first choice. Provider-default Claude calls, which
  had no retry chain at all, reach it too; explicitly named models and
  policy declines still never retry.

### Fixed

- Plain heartbeat appends to the lifecycle ledger no longer invalidate the
  panel's shared cache: its fingerprint tracks the last non-heartbeat row, so
  board refreshes hit the cache more often. Cached heartbeat times can lag up
  to 30 seconds.
- The managed `python3` shim no longer resolves its interpreter from the
  caller's cwd. A uv-adopted shim (`exec "$(uv python find)" "$@"`) picked the
  `.venv` or `.python-version` of whatever project it ran in, or failed when
  that pinned version was absent. `install.sh` and the managed `update.sh`
  reconcile now repoint an owned shim of exactly that shape at the OMS
  runtime's version-free `bin/python3` (`oms_install_python_shim_repoint`), so
  existing hosts converge too. The legacy line stays recognized, so reinstall
  and uninstall still own it; a launcher that differs from that form by even
  one byte (user lines appended, a trailing blank line) is never touched. The
  runtime path is single-quoted in the shim, so a `$`, backtick or quote in it
  stays literal.

- Codex read seats now disable web search and the apps connectors in effect:
  `-c tools.web_search=false` was parsed and discarded since codex PR #13675
  (the tool defaults to Cached), so it is replaced by
  `-c web_search="disabled" -c features.apps=false`. This corrects the earlier
  claim that the key was probe-verified. User `mcp_servers` still load.
- Antigravity role routing seeds the flash line for whichever Gemini
  generation the catalog lists, so a new generation (3.8) routes without a
  registry edit.
- A running worker's guard no longer fails on `gitmeta` when another main's
  residue cleanup unregisters a sibling worktree that was already dead and kept
  at the worker's snapshot: removing that whole entry is reported as soft
  `sibling-cleanup`. A partial removal, any other removed worktree, or
  `OMS_WORKER_GUARD_STRICT=1` stays hard.
- Mains can work in parallel on their own `oms/*` branches and worktrees
  while another main's workers run: a running worker's guard reports another
  main's `oms/*` work branch moving as soft `work-branches` (the branch checked
  out in the shared repository and HEAD stay hard), and a detached sibling
  delegate that started after the worker's snapshot and finished with its
  worktree kept is reported as `kept-sibling` too. `OMS_WORKER_GUARD_STRICT=1`
  keeps both hard.
- The delegated-worker guard no longer fails a run for concurrent activity it
  cannot attribute to the worker: Codex app turn-diff refs under `refs/codex/`
  join remote-tracking refs and stash on the soft surface; a sibling delegate
  that was live at the snapshot and then finished with its worktree kept is
  reported as `kept-sibling` instead of a `gitmeta` violation (a removed
  marker or any other metadata change stays hard); and the artifact index
  store's own compaction is accepted only in its exact shape (byte-identical
  survivors in order, new rows last, oldest rows dropped, row count past the
  keep floor). A rewritten survivor or an erased middle row still fails.

- A Codex turn that completed after a stream-reconnect notice
  ("Reconnecting... 2/5") is no longer read as a failed turn. Only
  `turn.failed`, or an error the turn never closed after, fails it. The
  misreading discarded a finished worker patch, about 1.07M tokens of work.

- `plan-from-spec` accepts a planner task that omits an empty `depends`
  list; one such omission used to fail the whole autopilot proposal.

- A seat answer that quoted a policy sentence (in quotes, curly quotes or
  backticks) was recorded as a policy decline; the best-scoring Codex seat of
  an audit was dropped this way. Quoted sentences no longer count, while a
  bare refusal sentence and structural `stop_reason` fields still do.
- The session that asked a live thread question no longer receives the
  answers a second time through the prompt and edit hooks: it already reads
  them from its own `peer-ask` or `consult` output. The question turn records
  a hash of the asking Claude Code or Codex session, and the hook skips
  `answer` and `note` turns for that session only, and its own question. One council launcher took
  about 50 KB of its own answers this way, one answer per prompt, long after
  reading the artifacts.
- `oms uninstall` failed on every fresh default install, so nothing could be
  removed. Removing the Codex marketplace table let Codex drop the comment
  line above it, which was the end marker of an OMS usage block; the
  managed Codex HUD and usage blocks are now removed before Codex rewrites
  its config. A `codex mcp add` table that Codex placed inside the HUD block
  at the end of the file is kept and no longer makes the HUD read as
  customized. A provider CLI that was never installed no longer blocks
  removal when its own config shows no OMS registration; a registration that
  is present still requires the CLI. Uninstall also runs under the OMS
  runtime so 3.9 and 3.10 hosts can read the TOML.
- `oms doctor` reported a healthy install as failed on hosts whose
  `python3` is 3.9 or 3.10 (Amazon Linux 2023, RHEL 9): the installer wrote
  the Codex config with the 3.12 OMS runtime, but a standalone doctor read it
  with the host Python, which has no TOML parser. Doctor now runs under the
  OMS runtime when one matches the lock, as the installer's own doctor does.
- A fresh Linux host with no `python3` (Debian, Ubuntu, Fedora and Arch
  images ship none) stopped the installer, although it installs uv and its
  own Python anyway. With neither `python3` nor uv, the installer now reads
  the uv pin from `tools.lock.json` without Python, verifies the archive's
  sha256, builds the OMS runtime, and points the managed `python3` shim at
  that runtime's stable launcher. Missing git, tar, gzip or find are installed
  through apt, dnf, microdnf, yum, zypper, pacman, apk or brew; on macOS
  without Command Line Tools the stub `git` is recognized and the error
  names `xcode-select --install`. A musl libc host such as Alpine, where
  the pinned glibc builds cannot run, now stops before installing anything.
- Building the private OMS Python failed for users whose shell sets uv
  preferences for their own projects: `UV_PYTHON_PREFERENCE=only-system`
  made `uv venv --managed-python` refuse, and `UV_PYTHON_DOWNLOADS=never`
  refused the download. The runtime build now drops those interpreter
  choices (and `UV_PYTHON`, `UV_NO_MANAGED_PYTHON`, `UV_CONFIG_FILE` and
  similar) while keeping proxy, mirror, offline and cache settings, and it
  trusts the system certificate store as `curl` does, so a TLS proxy the
  host trusts no longer breaks only the Python download.
- `oms land` no longer treats a GitHub run that GitHub itself skipped as
  passing CI: such a run verified nothing and now reports `ci run-skipped`.
  Only `--ci-wait 0` reports `skipped`. A commit without workflow files no
  longer waits the whole CI budget and then fails as a timeout. A
  zero-padded `--ci-wait 08` is decimal instead of an octal error after the
  push.
- `answer-quality` classified a Claude refusal that closed with
  `is_error=0` as an answer; a `reason=refusal` stop is now `blocked`.
- Any unexpected error in live thread delivery is now contained like the
  other prompt-hook advisories instead of stopping the prompt hook.
- A live thread whose first row is valid JSON but not an object raised
  `AttributeError` out of the prompt and edit hooks; it is now simply not a
  live thread. An ask seat found this unprompted during an A/B round.
- Live thread delivery no longer pours every peer answer into every session in
  the repository. A session that has not acked the thread gets `answer` turns
  as a 280-character preview with their byte size and the exact
  `oms thread updates ... --max-bytes 65536` call; questions, decisions and
  notes still arrive whole, and acking restores full answers. The message is
  now built before the delivery cursor moves, so a failed check no longer
  drops a batch. One observed session received about 60 KB of another
  session's council this way.
- The global rules drop a duplicated CI bullet and move the templates-only
  policy line into this repository's `AGENTS.md`; every requirement is kept.
- `oms land --ci-wait N` could end with `ci timeout` without querying CI once
  when the clock crossed a second between setting and checking the deadline;
  with `--ci-wait 1` under CI load this skipped the install update. The wait
  now always makes at least one query.
- Claude read seats no longer point plan mode at the owner's `~/.claude/plans`,
  where 18 seat prompts' plan files had collected; each call gets a
  project-relative `.oms/tmp/claude-plans-*` directory (a directory outside
  the project is ignored for the home default) that is removed afterwards,
  only at its physical spot inside the seat's directory.
- A Claude refusal keeps its safeguard category: the stop-reason line of a
  refusal gains `category=` (e.g. `reasoning_extraction`, read from the
  refused message; a value that is not one token is recorded as
  `unrecognized`), and a `reasoning_extraction` decline says to drop the
  reasoning request instead of retrying. A refused stream without a result
  envelope is now a refusal rather than a truncation, so like a refusal with
  an envelope it is no longer re-sent along the safeguard model chain. Other
  stop-reason lines are unchanged.
- Quoted peer bytes can no longer close their own fence. Synthesis and thread
  replay blocks, the debate frame, delegated review findings, compiled context
  and planner council evidence each carry a random id on both the open and the
  end line, and the end line always starts a line, as Anthropic's Opus 5.5
  prompting guide advises for pasted text. The ids are plain text:
  mitigation, not a boundary.
- One-shot and repair delegate prompts name the early stops an unattended
  worker must not take (a summary that only announces the next step, an offer
  to continue, non-blocking decisions); interactive delegation is unchanged.
- A Claude seat whose clean `end_turn` answer quoted a refusal pattern was
  recorded as a policy decline and dropped; all three Claude seats of one
  council were lost this way. Claude's converted stop-reason line now settles
  it; Codex and Antigravity text refusals are still detected in closed turns.
- `peer-ask`/`peer-review --print-timeout` help stated a 5m default; it is
  Antigravity's print-mode wait and follows the verb wall (15m ask, 20m review),
  and `peer-ask` listed a 10m `OMS_PEER_TIMEOUT` default instead of 15m.
- Live hook delivery can pass through one validated thread row above its usual
  byte budget, preventing a large complete update from wedging that session's
  cursor. CLI byte limits remain strict. Thread text files now retain leading
  indentation, blank lines, and trailing spaces.
- Checkpoint patches now use color-free `a/` and `b/` paths regardless of Git
  display settings. Creation and restore refuse current intent-to-add entries,
  and verification rejects older patches that cannot reproduce their saved
  tracked state before restore changes files or creates a recovery backup.
  Restore refreshes Git's cached index stat data after reversing unstaged
  changes, so staged and unstaged edits to the same file restore reliably.
- A Notion journal page whose body needs more than one 100-block request is
  created with an empty content hash and gets its final hash only after every
  batch lands. An interrupted overflow append used to leave a truncated page
  carrying the final hash, so the retry reported it unchanged; the retry now
  finds the page by key and rebuilds its body.
- `oms land` runs its gate in a detached worktree of the verified commit, as
  CI checks a fresh clone. The session driving the checkout writes its own
  `.oms` (handoffs, fail-ledger rows) during a 25-minute gate, and the gate's
  purity check failed a green commit on exactly those writes; untracked files
  no longer reach the verdict either. A tree left by a killed job is removed by
  the next landing.
- The Codex app notification no longer calls a Claude turn finished while that
  session's background tasks still run: such a turn stays silent, and the turn
  that ends with none pending announces the run once. The project label is the
  session's own directory, not wherever the shell last changed into.
- Codex GPT-6 is seeded in the price order (astra, sol, luna, the catalog's
  own priority), so a delegated write worker runs `gpt-6-sol` and routine work
  `gpt-6-luna` instead of every route falling back to the provider default.
- `oms job-digest <id>` no longer aborts before the log sections when `sacct`
  fails; unavailable or empty accounting reads as unknown, not success.
- Foreground tool installers can borrow their live parent's lifecycle lock
  without acquiring ownership or release authority, preventing nested update
  deadlocks while retaining standalone serialization.
- Preserve native standalone Codex updates and discover installed provider/Node
  paths in unattended timers without sourcing shell startup files.
- Reinstalling the Claude hooks converges each OMS row's command, timeout and
  matcher and drops duplicates; before, only the command was rewritten, so a
  deleted Stop timeout stayed deleted. A hook is OMS-owned only when its exact
  `bash <root>/scripts/<script>` command points at this or a verified earlier
  OMS checkout; a same-named script elsewhere or a wrapper stays the user's.
  Remove no longer drops a whole entry that also holds user hooks, and a row
  moved to its matcher is split out, so user siblings keep their metadata and
  order. `oms doctor` and `--surfaces` read
  the installer's contract and fail on duplicate, retired or drifted rows.

### Changed

- `oms land`'s default gate is `check.sh --affected --ci-parity`: a full
  selection runs lint and the quick lane instead of the 50-minute local full
  gate CI repeats, plus operator-tools when a tier-routing input changes; test
  stages run with every registry provider CLI hidden from PATH, and changed
  shell files are parsed by a real Bash 3.2 (docker `bash:3.2` or macOS
  `/bin/bash`, skipped with a reason otherwise). Those catch the two CI
  failures f698ac9's local gate missed. Install accepts either a full local gate or a
  successful CI run whose jobs executed the full selection for the SHA
  (`ci-query.py scope`); affected-only or unreadable runs never install, and
  `update.authority` records the proof.
- CI's scripts-smoke shards split by measured cost (`# smoke-weight:` lines)
  instead of round-robin, and the focused stages are re-ordered from five full
  runs, so neither one slow test nor operator-tools stretches a lane (estimated
  max 654s to 505s for smoke, 839s to 572s for focused).
- The current-thread rule (owner task, valid id, thread file, TTL) lives once,
  in `thread_live.current_thread`; `thread.sh` calls it and the prompt and
  edit hooks use it in process instead of starting `thread.sh current`.
  `thread_live` loads its durable-jsonl helper through the bytecode cache.
  While a thread is current, the edit hook fell from about 90ms to 37ms.
- The project graph's freshness check hands its parse of `graph.json` (25MB
  in this repository) to the `load_graph` that follows in the same process
  instead of parsing it twice: `oms graph project context` 718ms to 601ms,
  and `oms runtime context` gains the same.

- A council seat that answers in full but misses required `--deliberation`
  headings is re-asked once, in the same round, to restate its answer under
  every heading, instead of being dropped as a non-answer. On 2026-10-01 a
  planning seat that omitted only `Recommendation` failed a whole autopilot
  proposal.

- `oms state` (and so `oms inbox`) starts its independent read-only collectors
  at once instead of one after another (681ms to 305ms), and `state-verify`
  does the same for its engines (924ms to 355ms, part of `oms doctor`).
  Outputs and health verdicts are unchanged.

- `model-doctor` probes its providers concurrently and replays their rows and
  stderr in list order (2.0s to 1.4s). The prompt hook's journal tick is
  skipped while the stamp the journal wrote for its last prompt tick still
  holds: the same HEAD, event-log and day-marker sizes, and before the
  journal timezone's next midnight. A distill that did not complete leaves
  no stamp. That saves one Python start (about 50ms) on most prompts, and the
  Stop hook's journal tick skips the same way (100ms to 56ms).

- The install lifecycle smoke test counts `dirname`, `basename`, `readlink`
  and `uname` launches across its fixture, enforces a combined budget of 800,
  and checks that doctor launches no `tool-lock.py get` process.

- A routed read call records its verifying, review and done transitions
  from one `agent-events transition --then STATE:KEY` process instead of three
  (the rows and idempotency keys are unchanged), and `agent-events.sh` and
  `approval-inbox.sh` run through the bytecode cache.

- Peer calls (`agent-call`, `peer-ask`, `peer-review`, `peer-delegate`) reuse
  the nvm default bin dir they resolved last time while the alias files and
  installed Node versions are unchanged, instead of sourcing nvm.sh and running
  `nvm use default` (about 200ms) on every call.

- The local parallel gate (`check.sh --parallel`, which `oms land` runs) splits
  focused stages over eight lanes and scripts-smoke over six shards, and
  `goal-drive-recovery` runs as two stages (`OMS_GDR_PART=1|2`); focused stages
  are registered in an eight-lane longest-first order that CI's four lanes
  also share. Gate wall time fell from 414-431s to 209-220s (two interleaved
  n=3 A/Bs: four lanes 422s median, eight lanes 317s, eight lanes plus the
  split 213s). Four dead helpers left by earlier changes are gone.
  `graph-smoke` runs its unittest classes four at a time through
  `tests/run-unittest-classes.py` (161s to 57s), and the lane order was
  re-derived for it.

- One `oms doctor` run, including its report child, model-doctor and other
  descendants, starts each external probe (same resolved binary and argv)
  once and replays the result through `scripts/lib/doctor-probe-memo.py`.
  The doctor owns a per-run cache directory and removes it on exit. Repair
  re-checks start fresh, and stdout, stderr and exit status stay
  byte-identical to an uncached run. Before this, one run started
  `claude --version` six times.

- The runtime evidence envelope behind `oms state` and `oms inbox` resolves
  each source file's path once instead of once per row: with 3,640 artifact
  rows the build fell from 557ms to 156ms (profiled), and it no longer grows
  with path resolutions per row.

- Runtime activation (`doctor`, `update`, `auto-update`, and so `oms inbox`)
  reads the Python and Node pins with the awk lock reader instead of one
  `tool-lock.py` interpreter start per field: 256ms to 40ms per activation
  (interleaved n=3, minimum of 7 runs each).

- The Bash and edit tool hooks resolve the hook repo inside their one python
  pass, and the Stop hook relays the turn and resolves the repo in one helper
  call: fail-ledger 38ms to 28ms per Bash call, syntax-guard 91ms to 73ms per
  edit, turn-guard 138ms to 113ms (interleaved n=3, minimum of 9 runs each).

- Prompt and Stop hooks run `hook_state.py` and `work_journal.py` through
  `scripts/lib/cached-main.py`, which reuses their compiled bytecode instead
  of recompiling them on every start: skill-router 197ms to 173ms and
  turn-guard 165ms to 144ms (interleaved n=3, minimum of 9 runs each).

- Plan and git-guard hot paths start fewer processes. `agent-plan.sh` runs
  its engine from `scripts/lib/agent_plan_core.py` through the bytecode cache
  instead of recompiling a 1,326-line heredoc on every call; the safe Git
  config guard reuses a pass within one process for byte-identical config;
  task-assignment resolution needs one interpreter instead of two; shared
  libraries no longer start `dirname` or repeat `uname`. Measured on
  `tests/goal-drive-recovery-smoke.sh`, interleaved three runs each: 295s to
  279s (-5.6%), against a run-to-run spread of 2-3s.

- Tests had grown faster than code (0.54 to 0.70 test lines per code line
  from August to October; 128 of 191 commits since September added tests,
  8 removed any), with Claude and Codex alike. Each addition met the old
  rule locally, so the changes act on the structure instead:
  - review seats no longer hunt for missing tests; `Missing tests:` names an
    existing test to extend for a finding no test exercises, and `none` is
    the expected answer (the section had been filled in 54% of 93 seats);
  - the global and repository rules prefer extending the nearest test, ask a
    new test to name the path no test exercises, and drop tests with the
    behavior they cover;
  - `oms land` and `check.sh --affected` print the change's net test and code
    lines;
  - a failed land gate records its failing stages, and a failed smoke test by
    name (`check: <suite>.<test> FAILED`), in the fail ledger: the data a
    later round needs to retire tests that never catch anything. Each land
    receipt keeps the push's test and code growth.
  A five-seat council (2026-10-01) found the review gate still failed on a
  "missing test" and that smoke failures went unnamed; both are fixed. It
  rejected a hard test-ratio gate and deleting tests that never failed
  without a targeted mutation check, and asked that shared fixture helpers
  stay allowed.

- The README is short again: a banner, badges, a one-line install, a
  how-it-works diagram, what to say and a one-line-per-row feature table.
  Install details moved to `docs/INSTALL.md`, and the skill-layer note to
  `docs/COMPONENTS.md`; nothing was dropped. The README states what the
  installer changes (global rule files moved to backups, agent settings,
  files in your home, the daily update) and how to update or uninstall, and
  `docs/INSTALL.ko.md` gives the install details in Korean.
- A Codex read-only seat (council, review, consult) with no chosen effort now
  runs at `medium` instead of the user's configured default. On a seeded
  five-defect audit (gpt-6-sol, three runs each) medium found 13/15 like
  high, with 60% less input, 42% fewer tool calls and 47% less time. Any
  explicit `--reasoning-effort`, including `high`, still wins; write workers
  and other providers are unchanged.
- Seat usage records count the seat's own tool calls (`tool_calls` in the
  usage detail and `provider_usage`): Codex non-message stream items and
  Claude `tool_use` blocks. Seat exploration is most of a council's cost, and
  this is its cheapest direct measure. Codex counts only items that run
  something (commands, file changes, MCP tools, web search); rows written
  before this change have no count.
- Diff review seats are told to read the diff, the functions it changes or
  directly calls, and their existing tests, and to stop once each finding has
  line evidence. Seat exploration, not the prompt, is most of a review's cost:
  on a seeded diff (gpt-6-sol, two runs each) the bound cut input tokens 37%,
  output 56% and time 46% with the same recall. The tests clause is there
  because a bounded seat without it misreported existing coverage as missing.
- SubagentStop telemetry is no longer registered for Claude Code or the Codex
  plugin (Claude 11 hooks to 10, Codex 8 to 7); session boundary telemetry,
  which live peer discovery reads, stays. Install/update removes the old row
  and the Codex bridge still retires an old SubagentStop bridge entry.
-- `oms land` in the harness checkout gates with `check.sh --parallel`, the
  complete gate as concurrent CI partitions: two runs took 465s and 473s
  against 1709-2137s serial. Other repositories keep the plain `check.sh`.
 Retire Soul executors in favor of reviewed plan tasks and worker briefs.
  Keep legacy records as evidence, reject their reuse for execution or landing,
  and preserve task leases, scoped admission and exact-action approvals.
- Condense duplicated worker guidance, follow nested skill references, and stop
  excluding council responses merely because their sentences end in questions.
- Provider installation and automatic updates follow official stable Codex,
  Claude Code, and agy releases with checksum verification. Already-installed
  providers refresh even when OMS is unchanged; bootstrap tools stay pinned,
  and explicit tool locks retain reproducible installs.
- Context bundles include existing root and target-ancestor AGENTS.md files;
  omitted, truncated, or rejected rules create context debt without crawling
  unrelated documentation. Common rules clarify existing authorization and
  allow concise completion reports without mandatory headings.
- Reviewed task assignments carry provider-neutral model/workload routes through
  claims, execution, recovery, and review; unassigned tasks retain run defaults.
- Claude/Antigravity delegation supports bounded interactive follow-ups through
  native session IDs, within one isolated worktree and one OMS attempt. Each
  control turn is validated; explicit finish runs final verification. Protocol
  failures never trigger model retries or automatic patch application.
- Routine delegation selects the lowest seeded routable model through
  `peer-delegate --workload routine`, with parent-side task selection and no
  classifier call. Explicit pins stay authoritative;
  model names containing spaces remain intact.
- Automatic graph preparation uses the worker's default, Git-ignored graph
  cache, so follow-up queries and optional source bundles reuse the same snapshot.
- Delegates attach bounded graph orientation by default, using private snapshot
  caches and existing pack validation; explicit packs win and preparation failure
  falls back to direct inspection. No new hook or provider call is added. Fresh
  partial graphs now supplement runtime context without suppressing discovery.
- Project context treats an existing PROJECT.md as required, reports truncation
  or omission as debt, and prioritizes pinned project facts over recent summaries.
  Default context layers reject redirected paths without increasing byte budgets.
- Graph context reuses Unicode identifier matching, including short Korean words.
  PROJECT scaffolds and intent drafts record Decisions/rationale and explicit
  references; worker guidance covers missing documents and private-doc briefs.
- Default command discovery now shows 13 front doors; `list --all` retains 70
  core commands. Herdr pane control and standalone A2A HTTP bridge/Agent Card
  are removed together with their exclusive tests and extras dispatcher;
  native peer collaboration and CLI/MCP state queries remain. The standalone `semantic-eval` engine is retired
  in favor of current-HEAD admission checks and peer review; old reports remain.
- Generic keyword skill hints and implicit session budgets are off by default.
  Guard-disabled turns skip guard state and checks while journal finalization,
  live threads, and bounded prompt presence remain. Requested council seats
  and actual verification boundaries are unchanged.
- Codex installation safely retires exact temporary OMS user-hook bridge
  commands after verifying the enabled native replacement. Original bytes are
  backed up; custom hooks and unverified configurations are preserved.
- Timeout fallback fixtures resolve the actual Python interpreter before
  clearing PATH, so managed-runtime Bash launchers do not cause false failures.
- Stop-hook answer-format blocking is now opt-in with
  `OMS_TURN_GUARD_MAX_BLOCKS_PER_TURN=1`; the default no longer regenerates
  answers merely for a missing verification label. Session budgets, journal
  capture, and actual verification gates remain unchanged.
- Read-only council/review prompts omit the unused model-selection catalog.
  Participant defaults, debate rounds, evidence, routing, and optional
  synthesis remain unchanged; consultation guidance preserves requested seats.
- Removed daily and task-close recommendations to create skills from resolved
  failures or frequent commands. Tool-family usage telemetry is now opt-in
  (`OMS_USAGE_TRACK=1`); saved history, explicit forge, and actionable failure
  hints remain. Retired daily usage-hint thresholds no longer affect prompts.
- Skill matching reuses ASCII word boundaries and narrows generic triggers.
  Resume guidance no longer requires two extra journal reads; onboarding no
  longer produces skills by default, and trace avoids a fixed hypothesis quota
  or unnecessary multi-peer consultation.
- Runtime context inspects overlapping source roots once per candidate;
  peer prompt assembly reuses loaded model libraries without resetting the
  binary identity cache. Quoted-output redaction builds its unchanged sensitive
  pattern once per call, retaining path masking, line redaction and byte limits.
- Slimmed harness discovery and peer instructions using official GPT-6 Astra
  guidance: load relevant references, reuse coverage, and repeat verification
  only for changed inputs, failures, or unresolved risk. Required gates and
  provider/permission boundaries remain intact; no model defaults changed.
- Consolidated cockpit/inbox attention projection, recent-log readers, peer/MCP
  artifact extraction, graph-backed runtime context, and scheduler selection.
  Agent guidance groups existing commands into six work families; no public
  verbs, permission boundaries, or continuity stores are merged.
- Live collaboration reuses thread turns, locks, and existing prompt/edit hooks:
  opt-in `thread new --live`, bounded cursor-based `updates` (optional wait up
  to 30 seconds), and explicit idempotent `ack` receipts in the same log.
  Ordinary threads stay silent; no new timer, daemon, or hook is installed.
- Existing MCP peer tools also carry live messages/acknowledgments and read
  thread deltas without invoking a model. Core discovery remains 12 tools.
- Shared peer prompts and coding rules prefer decision-relevant source and
  evidence as input, concise conclusions and verification as output, and direct
  readable implementations over repeated code or speculative wrappers.

### Simplified
- Prompt and Stop hooks retain local journal capture without waiting on Notion
  or CI network work. Stop defers a bounded publisher for hosts without a timer;
  the maintenance tick handles backlog/current-day publishing and CI collection.
  Both reuse existing sync locks; open weekly reports stay local.
- Daily failure hints reuse the canonical actionable verdict. Peer presence
  reads at most 256 KiB of recent events instead of loading the entire ledger.
- Maintenance reads the thread catalog once per repository and preserves the
  current conversation even when its file is old.
- MCP discovery defaults to 12 core tools, including the graph viewer. Set
  `OMS_MCP_TOOL_PROFILE=full` for all 26; existing direct tool calls retain their
  contracts. Core discovery is approximately 45% smaller in serialized bytes.
- Execution Graph commits use goal-drive's exact patch commit and durable
  recovery transaction instead of independently staging changed filenames.
- Git hook installation supports linked worktrees and `core.hooksPath`.
  Release guidance uses `oms land` for one full gate followed by the unchanged
  committed HEAD; direct pushes retain full verification unless protected CI
  permits an explicitly selected quick hook.

### Added
- `oms land` is sibling-aware: a live autopilot run (`proposing`, `proposal-review`,
  `driving`) in another worktree of the same repository is reported at intake and
  waited for before the push, up to `--sibling-wait` seconds (default 1800). At the
  deadline the landing ends `blocked` with nothing pushed, so shared
  `refs/remotes/*` never move under a worker or an unreviewed proposal;
  `--ignore-siblings` skips the wait and records the override in the receipt.
- `oms intent draft` retries once on a fallback provider after a transient
  primary failure (timeout, 529/overload/rate-limit output, or an empty answer
  window). `--fallback-to PROVIDER|none` controls the seat; direct `codex` and
  `claude` drafts default to the installed counterpart, the retry gets a
  doubled parseable timeout, and fallback provenance retains both
  repo-relative call artifacts.
- `oms init` registers its just-seeded canonical repo root with the `oms tick`
  registry. It is idempotent and reports `registered`, `already registered`, or
  `not registered`; an unavailable tick helper or unwritable registry does not
  prevent local `.oms` initialization.
- `oms tick`: an hourly user-level timer sweeps registered repos (journal
  sync, attempt reconcile, threads idle over 7d closed, stale Codex plugin
  cache refreshed) so a session starts on a swept tree; it also closes
  goal-less task packets idle over 7d, retires all-done plans idle over 14d,
  resolves mechanically recovered and exactly superseded artifact failures,
  and retires one-shot stale fail-ledger rows older than
  `OMS_TICK_FAILURE_STALE_DAYS` (14d). `OMS_TICK_RETIRE=0` leaves task, plan,
  and failure-ledger retirement alone while artifact resolution continues; gc
  stays opt-in, and the receipt plus summary line expose `tasks_closed`,
  `plans_retired`, `artifacts_resolved`, `artifacts_superseded`, and
  `failures_retired`.
- `oms land`: gate, push, install refresh, and CI wait as one detached job
  with a receipt beside its gate log under
  `$XDG_STATE_HOME/oh-my-setting/land/<repo-slug>/` (`oms land status`), so an
  agent starts a landing and reads the outcome instead of spending turns
  watching the gate.
- `oms graph project coupling`: co-change pairs from Git history scored by
  Code Maat's temporal-coupling measure (shared commits over average
  revisions), bulk commits skipped and counted, deleted paths dropped, each
  pair annotated `structural: true|false` against the Project Graph so the
  coupling no parser extracts (config to code, fixture to module, shell to
  Python) is the visible remainder. `--path` focuses, `--limit` bounds the
  JSON; nothing is written to `graph.json`; harness children may run it.
- `oms graph project blast --limit N` bounds every JSON list and reports
  `limits`/`truncated`/`omitted`; the MCP `oms_project_graph_blast` tool passes
  `--limit 120`. On a real change set the tool used to return JSON cut
  mid-object at the server's 60,000-character output limit.
- A versioned `ui://oms/project-graph/v1.html` MCP Apps resource and
  `oms_project_graph_render` tool surface the bounded production graph in
  compatible Codex clients. Selecting a node now fills and focuses an editable
  instruction draft; sending remains explicit, with a clipboard fallback.
- Project Graph parity surfaces distilled from Graft without adding its
  runtime dependency: deterministic doc/comment summaries, bodies-free
  `project api`, exhaustive symbol-grouped literal `project search`, matching
  MCP tools, and explicit parsed/unparsed extension coverage.
- Tool capabilities for the execution graph (`oms_graph/capabilities.py`):
  a tool node may say `{"kind": "tool", "tool": "plan_acceptance" |
  "project_context" | "commit_bound"}` and the runner builds the exact
  argv with no shell; the registry owns the effect (a conflicting
  declaration is `invalid_effect`), the parameters, and the two scripts it
  may name. Bundled specs use capabilities only. Raw `command` nodes stay
  legal for operator-authored specs and get an `unverified_effect_declaration`
  warning when they declare `effect: read`.
- `oms runtime context --target` is repeatable (`plan_context(targets=[...])`;
  the manifest lists `targets`), so `peer-delegate --context-pack
  --context-manifest` now compiles every pack file into the bounded bundle as
  a required direct target instead of the first one only.
- Graph Runtime v2 (`docs/GRAPH-ENGINEERING.md`, "Selector versus
  identity"): task selection and task identity are separate. `plan_task:
  "next"` is resolved by one read-only peek before anything is scheduled,
  the concrete id is frozen on the `node_started` row, and `bind_task` /
  `plan_task_from` carry it to downstream nodes as a run-scoped binding
  folded from `events.jsonl` (no second store) — `implement` choosing `t1`
  means `land` lands `t1` after the plan's `next` has moved on, which the
  previous bundled `goal-drive` could not guarantee (its `land` re-read
  `next`). `binding.<name>.*` facts, validator codes for binding misuse,
  `blocked` with `required_resources: task_binding` for an unbound reader,
  `exec status` binding display, and a real two-task `goal-drive` E2E.
- `--jobs N` is real concurrency: a scheduler wave runs on a stdlib thread
  pool while the coordinator stays the only `events.jsonl` writer; the same
  task, unknown or overlapping scopes, landings, write tools, and a second
  dynamic selector never share a wave (proved with a barrier worker, not a
  wall clock). `wave_id`/`wave_index` on `node_started`.
- The read-tool cache key carries a workspace fingerprint (tracked edits,
  staged blobs, untracked files; `.oms/` excluded) and fails closed on an
  unhashable tree instead of replaying a stale result behind an unchanged
  HEAD.
- Context handoff: an agent node's `context` builds a project-graph pack
  that `plan-run --context-pack FILE` validates as a typed input and
  `peer-delegate --context-pack` renders into the worker brief as
  orientation (never source bytes, never wider `allowed_paths`);
  provenance (`project_graph_revision`, `context_pack_sha256`,
  `context_file_count`) is recorded on the node's `node_started` row.
- `oms graph exec commit --binding NAME`: the exact, parent-only commit of
  a bound task's landed patch (paths from the stored patch, strangers
  refused, `--no-verify` like the goal-drive driver) so a multi-task run
  can land again on a clean tree; tool nodes see `OMS_GRAPH_TASK_<NAME>`.

### Changed
- The default hook bundle no longer starts telemetry after every tool call or
  applies a Claude-only model-tier policy to every implementation edit.
  Session/subagent lifecycle telemetry, syntax feedback, failure memory,
  routing, handoff, and the high-risk verification guard remain. Updating also
  removes those two retired rows from existing Claude settings while preserving
  user-owned hooks.
- Live-peer warnings now have one owner: the first-prompt router. A clean
  `SessionEnd` retires a neighbor immediately instead of warning for another
  15 minutes, and the SessionStart resume hook no longer repeats the same
  ledger scan and warning.
- Session start no longer checks or builds the Project Graph and no longer
  writes an execution-graph shadow. Graph readers already build or refresh
  lazily, while `project ensure` and `exec shadow` remain explicit; this removes
  up to 13 seconds of serial graph work from a hook capped at 10 seconds.
- The delegated-worker guard now reports a change limited to remote-tracking
  refs or stash as the soft `remote-refs` surface: it warns and records that
  the change is not attributable to the worker, while strict mode and local
  refs/HEAD remain hard failures.
- `goal-drive` silences stale commit-intent diagnostics for a foreign run's
  closed (`landed` or `superseded`) chain while preserving its recovery and
  parking projection for current-run, legacy, and open foreign chains.
- The Work Journal's Notion transports retry one ntn CLI timeout or HTTP
  `urlopen` timeout once with a doubled timeout, keeping the pair within three
  times the caller timeout; HTTP and other transport failures are not resent.
- `oms autopilot propose` now archives a fully completed plan from a
  superseded `PROJECT.md` contract before calling the planner, so a successor
  proposal starts from a clean task graph and can apply without dependencies on
  retired task IDs. Unfinished predecessor plans still refuse safely.
- `oms autopilot --allow-verifier-change` now forwards its bound consent to
  `plan-from-spec`, which omits the otherwise useful verifier-in-scope advisory
  when the contract already permits that landing path.
- Hooks capture a handoff digest silently at 30% context left
  (`OMS_CTX_CAPTURE_PCT`), ahead of the 15%/8% advisories, and the Stop hook
  blocks once per further quarter past a session budget of 200 turns or 6
  hours (`OMS_SESSION_BUDGET_TURNS`, `OMS_SESSION_BUDGET_HOURS`; 0 disables)
  so a long session lands what is verified and hands off instead of running
  until the context dies. User decision of 2026-09-03; it supersedes the
  2026-08-06 council verdict that kept context handling advisory-only.
- The peer ask seat default timeout is 15m (was 10m): the codex seat answered
  36 of 48 asks since 2026-08-08 and timed out on the rest at exactly 10m.
- `oms fail-ledger list` classifies a single unresolved failure recorded
  against another commit as `stale` (not actionable, not retiring); the
  resume hook, `oms state`, and the inbox count those apart, so a session
  no longer starts with fixture and one-off rows from an older tree in its
  "actionable" headline. A recurrence across commits stays actionable.
- The resume hook prints idle ages: `task ... (active, idle 2d)`, `no goal
  recorded` when the packet has none, and `idle=Nd` on the plan line.
- Journal `handoff` rows carry the digest's last assistant summary as their
  outcome instead of the fixed "Session handoff captured" label.
- Coding guidance is now explicitly evidence-first across the install-wide
  rules and delegated implementation briefs: agents search and trace before
  editing, rank source/tests/docs/history ahead of inference, lower confidence
  in unfamiliar scientific/HPC/ML code, debug with discriminating hypotheses,
  and report What changed, Why, Evidence, Verification, and uncertainty. This
  extends the existing minimal-change and `oms-trace` contracts without adding
  another mode or state store.
- `oms doctor` names the remedy under a stale artifact-index reference
  warning (`oms artifact-index prune --stale`, the operator's call because
  rows are evidence) instead of listing the stale rows with nothing to run.
- `agent-events start --then STATE[:KEY]` (repeatable, with `--then-actor`
  and `--then-actor-kind`) appends the routed opening transitions in the
  creating process, with the same validation, actor, and idempotency keys
  `transition` would record, so a replay meets the same rows. The provider
  router opens an attempt with one command instead of three (create,
  starting, working): two interpreter starts fewer per delegation.
- The artifact-index path normalizers ask `uname` once per process instead
  of once per path: the kernel name is cached in the parent shell before the
  command-substitution calls that inherit it (an artifact-index append ran
  eight of them; `artifact-index.sh` five per invocation), and agent-plan's
  host path helper caches it the same way. The durable-writers suite spawns
  109 `uname` processes instead of 534.
- Locks for state under the temp directory (test fixtures, throwaway
  checkouts) live in a per-user directory under that temp root instead of
  `~/.cache/oh-my-setting/locks`, which suites run outside `check.sh` had
  filled with fifteen thousand empty flock files on one workstation. The
  choice keys off the state path alone, so every process resolves the same
  lock; the directory must be owned and not a symlink before a lock is
  opened through it, and `OMS_LOCK_DIR` still wins.
- A Work Journal tick with nothing dirty no longer fsync-rewrites the summary
  index: the rendered index is compared with the file first, and the dirty
  and renderer bookkeeping is written only when it changed. Every prompt,
  Stop, and session start ticks the journal, so that was one durable write
  per prompt for a byte-identical file.
- The focused gate stages are registered in an order that balances the four
  CI lanes: `--focused-lane I/N` takes every Nth registration, and the old
  thematic order put goal-drive-recovery (318s) and graph (213s) in the same
  lane, so one lane ran 677s while another ran 184s. The new order interleaves
  a longest-processing-time assignment of the measured costs; the projected
  lanes are 412/410/406/409s, and the comment above the block says how to
  re-derive it when a heavy suite changes.
- `oms doctor` names the remedy under a tool version drift warning once per
  report (`oms install-profile --reapply --upgrade` restores the locked
  release; a newer release is adopted by updating `tools.lock.json` with its
  digests) instead of repeating a warning nobody can act on.
- The Git execution-boundary guards that front every harness git call no
  longer start python3 twice per call: the command-scope `GIT_CONFIG_*`
  inspection and the hidden index-flag scan (skip-worktree, assume-unchanged)
  are pure shell with the same rules and messages, verified against the old
  implementation case by case. Those two starts were half of every python3
  process a goal-drive cycle spawned; the guard costs 22ms instead of 36ms
  and the index scan 7ms instead of 14ms. The repository config parse stays
  in python3.
- `agent-plan list --json` emits every task's `show` view in one process
  (`{"schema": 1, "plan_id", "tasks": [...]}`), and the execution graph's
  plan facts read it instead of running one `show --id` per task, so a route,
  shadow, or status no longer costs one interpreter start per plan task.
- The gate's `shellcheck` stage runs parallel batches, largest files first,
  instead of one serial invocation over the whole tree: 282s in CI and 160s
  on a workstation become about a third of that. Workers are bounded by
  `OMS_LINT_JOBS_MAX` (default 4) because the largest suite alone peaks near
  6.5 GB of parser memory; a failing batch still fails the stage. The
  `--quick` changed-file lint uses the same helper.
- `exec shadow` reconstructs where the graph stands against current reality
  before comparing (`shadow.reconstruct`): a primary whose proof holds is
  settled `completed`, an effect-free check whose proof fails is assumed
  `failed`, `bind_task` selectors bind the task reality names, and the
  comparison happens at the resulting frontier with a recorded `basis`
  (`frontier`, `successor`, `blocked`). An empty run's primary was always the
  entry node, so every earlier row compared `acceptance` against whatever the
  control plane said. `verify_active_task` now maps to `acceptance`.
- Project Graph ambiguity evidence is linear rather than quadratic (one edge
  per candidate with a shared candidate count); namespace-package imports,
  compound shell calls, conventional test directories, snake/camel queries,
  merge-base blast seeds, and pre-first-commit staged changes now resolve
  correctly. Project schema 2/parser version 4 rebuild old regenerable caches.
- Work Journal daily and weekly pages now open with a deterministic
  `At a glance` line, attach short judgment statements to short related-work
  context, date weekly decisions and next actions, keep daily decisions as
  callouts, and render a busy week's decisions as a compact list. Notion also
  keeps result and interpretation detail visually attached to its work item;
  `journal sync --recent-days N` can republish a bounded calendar window and
  its overlapping ISO weeks without touching the full mirror.
- `resume` reconciliation reads the frozen identity: a task under a live
  lease keeps its node `active` (the run reports `waiting`), an expired
  claim is `unverified`, and a write tool that died is `blocked` rather
  than re-run.
- The route evaluator orders attempts by event `seq`, so a repeat that
  already happened is walked past and a node older than its upstream is
  due again; a terminal reached by alternative edges is not a join.
- Bundled `coding-change` routes `changes_requested` to a `replan`
  terminal: `plan-run --id` accepts a review task only with `--land` and
  the requeue (`agent-plan release`) belongs to the parent, so the graph
  invents no repair transition. Both bundled specs now select with
  `next`, bind `work_item`, and commit exactly after landing.
- The plan adapter accepts only concrete nodes and its read allowlist gains
  a bare `next` (`--claim` is refused at the argv boundary).
- `oms graph`: a Project Graph and an Execution Graph above the existing
  control plane (`docs/GRAPH-ENGINEERING.md`). The Project Graph is a
  deterministic, content-addressed structural graph of the repository
  (Python `ast`, bounded shell regexes, Markdown references; `EXTRACTED`/
  `INFERRED`/`AMBIGUOUS` edge confidence) with `map`, `find`, `neighbors`,
  `trace`, `blast`, `analyze`, and bounded task `context` packs that reuse
  `oms runtime context` for bundles. The Execution Graph makes orchestration
  a first-class, validated GraphSpec with typed semantic outcomes separate
  from the plan lifecycle, proof-backed completion (a claimed `completed`
  without its receipts is `unverified`), budgeted repeat edges, gates,
  joins, subgraphs, a pure route evaluator with model-free route fixtures,
  append-only run events with idempotency keys and resume from disk, a
  write-scope-aware scheduler, and an agent-node adapter that only ever
  calls `plan-run`/`patch-land`. Read-only MCP tools `oms_project_graph_*`
  and `oms_execution_graph_*` expose bounded views. `exec shadow` records
  evaluator-versus-control-plane agreement without taking authority.

### Fixed
- Removing a project template consistently reports the still-active private
  Git exclusion. Its `project-private status | grep -q` check ran under
  `pipefail`, so an early match could SIGPIPE the multi-line producer and
  silently suppress the otherwise actionable cleanup note.
- CI-status and autonomy-verification smoke assertions no longer pipe captured
  output into `grep -q` under `pipefail`. Under gate load the reader could
  close first and report a false failure even though the required state was
  present; direct stdin checks keep the same assertions deterministic and
  include the captured status in any future verification failure.
- `plan-from-spec` now distinguishes a delegating suite's execution from an
  inspection-only path reference: `bash -n` and ShellCheck can inspect a
  suite, while direct, shell, source, and `bash -c` execution remain refused.
- `plan-from-spec` refuses a task verify that would spawn a delegation
  inside the worker (the goal-drive, autopilot, plan-run, executor, provider
  integration, model-routing, read-time-expiry and patch-land suites, the
  full gate, or a `run-smoke-shard --only` test whose body invokes those
  scripts), naming the suite at propose time instead of letting the worker
  fail on the delegation depth cap after its whole wall clock.
- The `oms tick` timer and cron line carry a PATH with the resolved tool
  directories (ntn, codex, gh, claude, agy, `~/.local/bin`): a user manager
  runs with a bare system PATH, so the first unattended sweep could not have
  reached Notion once rows were pending.
- `oms land` launches its detached job with job control on, so the gate no
  longer inherits ignored SIGINT/SIGQUIT (its interrupt tests failed under
  that); the install-refresh stage now recognises the harness checkout by
  remote URL instead of `.git` path, which never matched a worktree.
- `oms fail-ledger resolve` refuses a fingerprint the ledger never recorded
  instead of appending a phantom resolved row.
- The runtime projection accepts the `stale` failure attention state; the
  first stale row made `oms runtime envelope show` fail and the resume hook
  print `disagrees with runtime next -`. That line now says `runtime next
  unavailable` when the control plane has no action, the failure-attention
  smoke asserts the runtime envelope for stale rows, and a handoff digest
  with an empty last assistant summary keeps the generic journal label.
- `agent-supervisor wait` honors the submit contract: a job submitted with
  `--completion-state done` passes through `review` on its way to `done`,
  and `wait` used to return at `review`, handing callers a projection that
  had not landed yet (a CI run asserted `done` and read `review`). Review now
  settles a wait only for a job whose completion state is review.
- `oms journal sync` counts the summaries a retry window is holding back
  (`waiting`, with the earliest `next_retry_at`) and says so, instead of
  reporting "0 summaries updated" or "already up to date" as if nothing
  were pending.
- A Notion summary the exporter keeps refusing no longer costs a live HTTPS
  round trip on every prompt. Only a `Retry-After` scheduled the next attempt
  before, so the prompt hook's one-row sync re-failed the same page (a
  `NotionHTTPError` from July) at every `UserPromptSubmit` for weeks. A
  refusal is retried once on the next tick, then waits with exponential
  backoff from its second consecutive failure (one minute doubling to a day,
  recorded as `attempts`/`next_retry_at` in the sync state); new content for
  the period restarts the sequence, and the skipped row hands its tick slot
  to the next summary instead of starving it.
- `oms journal observe` no longer fails silently. A `--verification-status`
  or `--event-type` outside the journal's sets is refused by the parser with
  the allowed values, and a refused record (an unregistered source type whose
  file is not a JSON record, a schema violation) prints one bounded
  `error: work journal: ...` line with the journal's own fixed wording; OS
  and value errors name only their class, never a path.
- `agent-plan finish --refreeze-acceptance` took the touched-file set from
  `+++ b/` lines only, so a `git diff --binary` hunk (which has none) left a
  binary acceptance file's frozen hash stale and the next `accept` parked.
  The `diff --git a/X b/X` header now names the file as well.
- The Codex plugin's `SessionEnd` telemetry hook declared a 5s timeout, which
  Codex clamps to 3s and reports as an `error` item on every `codex exec`
  turn. The plugin's declared timeout now matches the cap (the hook finishes
  in well under 100ms). Codex also keeps a user-level `~/.codex/hooks.json`
  that oh-my-setting does not write; where that copy still says 5s the item
  persists until it is edited or regenerated.
- Raising only `OMS_ARTIFACT_INDEX_KEEP` above the 1200 high-water default
  (the documented way to keep older evidence through a `gc` sweep) made every
  artifact-index append and salvage refuse with "high-water >= keep", and the
  best-effort callers swallowed the refusal: receipts silently stopped being
  recorded while their guards stayed green. An unset
  `OMS_ARTIFACT_INDEX_HIGH_WATER` now follows keep with the default headroom;
  an explicit high-water below keep is still rejected.
- Project graph reference resolution is scope-aware (`PARSER_VERSION` 4,
  Python parser 3): a Python call through a parameter, local, or module
  variable yields no edge; a member of an import binding must exist in the
  bound file; a bare Python name never resolves to a method and a builtin's
  name resolves in-file only; a shell command word reaches only shell
  functions; `from pkg import submodule` binds the submodule file and
  `Class.method()` resolves to the method. On this repository the change
  removed 1,733 `AMBIGUOUS` and 1,146 `INFERRED` call edges (1,165 of them
  shell `git` invocations linked to a Python function named `git`) and added
  207 `EXTRACTED` ones, and the hub list stopped naming `semantic-eval.py::git`,
  `a2a-readonly.py::parser`, and `Graph.node`.
- Oversized Work Journal summaries preserve overview, decisions, blockers, and
  next actions before low-signal listings, end at complete lines with an
  omission marker, and derive `Has Blocker` from the complete local rendering.
  Bounded individual fields now end in `…`, and Markdown detail indentation is
  no longer flattened before Notion projection.
- The worker guard no longer fails a parallel delegate because a sibling
  delegate's `git worktree add`/`remove` was mid-flight at a capture. A
  registry entry without a usable checkout is exempt only while the residue
  marker beside it is live, re-checked at every capture (a marker that dies
  still fails the run), and `gitmeta` is re-captured briefly before it is
  named. Under load `oms graph exec run --jobs 2` had one worker of a wave
  end in `plan-run-exit-1 proof-missing=plan.task.<id>.patch_present`
  about one run in five, with the task released back to `ready`.

## [0.7.0] - 2026-08-20

### Changed
- The local gate now runs the real install/update/uninstall lifecycle.
  That suite was CI-only, and the split had a cost this round made
  concrete: a rename passed a green local gate and reddened all four
  install-e2e legs on one stale catalog assertion the gate could not see.
  It costs 38s in a sandboxed HOME and leaves the checkout's `.oms`
  byte-identical, so the blind spot is not worth keeping.
- One spelling per verb. The dispatcher carried five aliases — `run`,
  `state`, `init`, `thread`, `runtime` each redirected to a longer name —
  which is the same second entrance this project refuses everywhere else,
  and two of those long names (`oms-init`, `oms-run`) doubled the marker
  the `oms` command already provides. The short spelling every caller
  actually used is now the only one: `oms-init.sh`, `oms-run.sh`,
  `repo-state.sh`, `agent-thread.sh`, and `runtime-core.sh` become
  `init.sh`, `run.sh`, `state.sh`, `thread.sh`, and `runtime.sh`, the
  aliases are gone rather than redirected, and the retired spellings are
  refused like any unknown tool. The public tool list is unchanged at 69
  entries. Typed data labels keep their names (`state-verify`'s
  `runtime-core` finding family, `inbox`'s `runtime-core-unavailable`
  key): they are consumer contracts, not command names.

### Added
- Shadow judgments: `oms autopilot shadow` runs the re-entry gate's exact
  decision sequence read-only and appends one typed
  would-resume/would-refuse row (stage, predecessor digest, the live or
  dead claimant pid, observing session) to
  `.oms/plan/autopilot-shadow.jsonl`. The session-start hook calls it
  whenever a live receipt exists and surfaces the verdict in the resume
  block. Nothing is claimed, nothing resumes, the receipt never moves —
  this is the evidence the autonomy council asked for before any
  autonomous re-entry trigger is considered, measured by the same
  function the real verb runs rather than a second implementation of it.
  The ledger is ambient to the check gate (a session starting mid-gate
  must not read as a suite writing into the checkout), and reading the
  rows carries one caveat: the hook fires at every session start, so a
  would-resume with no re-entry after it is not by itself disagreement.
- The oms naming convention is now written policy and enforced. Artifacts
  the harness publishes into shared namespaces carry the oms marker
  (skills and output styles `oms-*`, MCP tools `oms_*`, work branches
  `oms/*`): `skill-forge add` refuses a new unprefixed project skill with
  the corrected name, the template project skills ship as
  `oms-ml-experiment` and `oms-dataset-safety` (a project holding the
  lesson under its legacy name keeps it — re-applying the template never
  installs a prefixed duplicate beside it), and the distribution smoke
  locks every shipped skill, output style, and manifest entry to the
  prefix. Stored unprefixed skills stay readable everywhere; only the
  add gate is strict.
- Consent-aware acceptance-manifest refreeze: `agent-plan finish
  --refreeze-acceptance` (patch-land forwards it under operator
  verifier-change consent, and replays it from the durable landing intent
  on `--recover`) recomputes exactly the manifest entries the fenced patch
  itself modified, from the landed tree, inside the finish transaction.
  Untouched entries keep their frozen hashes — an out-of-band edit to any
  acceptance file, before or after the consented landing, still parks —
  and every refreeze appends a typed row (old hash, new hash, task,
  landing receipt). The field campaign's park class (a consented, admitted,
  floor-verified landing that touches acceptance-listed files) becomes the
  clean path; without consent, behavior is byte-identical to before.
- `plan-from-spec --validate-spec FILE` preflights a spec candidate's
  acceptance contract with the same parser propose runs (state deliberately
  unchecked — a candidate is draft by design), and `intent adopt` now calls
  it: a custom acceptance missing its `- Required check files:` refuses at
  the adopt gate instead of surfacing at the first propose (field finding
  from the verb's first live campaign). The draft skeleton asks for the
  bullet whenever the checks are not a conventional entrypoint.
- Run-level single-flight and dead-session lease recovery. Every drive
  start records its wrapper pid as a claim on the run lineage (spec digest
  plus branch — never the receipt digest, which moves on every stage
  transition), so `reenter` now refuses while ANY claimant lives, the
  original drive included. Superseding a dead claimant requeues the
  claimed/running task leases that session still held — the field drill's
  tasks-exhausted park class becomes a clean resume — recorded as a typed
  requeue row naming the task ids and the dead pid. Review-stage and later
  leases stay untouched (the landing path owns their recovery), and a
  receipt with no claim rows gets no requeue: the operator release path
  remains for pre-claim history.
- Clear-Korean output, applied only where a human reads the result. Two
  surfaces, one policy: `output-styles/oms-korean.md` installs as a Claude
  Code output style (final replies only — thinking, tool calls, commit
  messages, code comments, and English conversations are explicitly out of
  scope), and `OMS_ANSWER_LANGUAGE=ko` rides a compact form of the same
  directive into the human-read peer prompts (ask seats, consult/advise via
  agent-call, review synthesis). Machine contracts never carry it: planner
  JSON and intent skeletons are excluded at the choke point, gate verdict
  seats are excluded entirely, and typed markers (VERDICT:, GATE:) stay
  verbatim where the block does ride. Unset means unchanged defaults.
- `oms intent` — the delegation front door (research round: Anthropic's 2026
  trends report names the delegation gap's blockers as persistent context,
  testable outcomes, and explicit constraints — the exact fields PROJECT.md
  already carries). `draft` asks a provider to expand one goal sentence into
  a structured candidate spec under `.oms/intents/` with provenance, exact
  consumed shape (Goal/Scope/Non-goals, Commands, single-line Required
  checks), answer taken only from the transport's Output window; `adopt` is
  the explicit approval act and sole PROJECT.md writer — it refuses under a
  live autopilot receipt, refuses over an existing PROJECT.md, refuses an
  acceptance that already passes (a pre-passing check cannot prove the
  work), warns when the acceptance reads scope-file content, and writes
  `State: confirmed` because adopting IS the confirmation. Generated specs
  never confirm themselves.
- `agent-plan lint-verify --verify CMD --allowed "p1,p2"` — the admission
  floor's content-read check as a standalone front door. The floor logic
  moved to `scripts/lib/verify-floor-lint.py` and the admission gate loads
  that same module (the plan-receipt idiom), so the lint and the gate
  cannot drift.
- `autopilot reenter [--reason]` — the audited entrance mirroring abandon's
  exit, landed after a three-family re-consult unanimously flipped the
  round-23 defer (its named preconditions — audited exit, spotlighted
  replay — had landed gate-green). A fresh session re-enters the live run
  with zero re-explanation: the receipt validates through the same digest
  gate every resume passes, a typed reentry record (predecessor digest,
  stage, disposition) is appended before any work — refusals are records
  too — and the receipt-derived continuation is exec'd, so execution comes
  from typed contract fields, never replayed prose. Proposal-review
  (re-entry cannot supply the parent approval), parked, done, and digest
  drift refuse; no new authority is created. Autonomous activation-hook
  triggering stayed out of v1 (one seat's dissent, recorded).
- Replayed thread answers ride the untrusted-content spotlight: the thread
  context renderer wraps every answer turn — another model's bytes entering
  a new seat's prompt — in the same metadata-generated markers the synthesis
  quotes carry, with the turn's own provider named. Question and note turns
  stay bare. One renderer covers every consumer (peer-ask, peer-delegate,
  agent-call/consult); debate fences are unchanged by design, and the
  fail-closed phase (treating an untagged cross-seat quote as a defect)
  waits for an observation window.
- `autopilot --allow-verifier-change` binds verifier-change consent into the
  immutable run contract at propose time: the receipt records it, every
  printed continuation carries it, goal-drive forwards it to plan-run and to
  each direct landing retry, and dropping or adding it mid-run refuses as an
  immutable-contract change — widening landing authority takes an abandon
  plus a fresh contract. Receipts written before the field existed still
  load and mean "never allowed". The attempt-capture byte cap now keeps the
  log head and tail with an in-log marker counting the dropped middle bytes
  (landed from the field campaign's Draft PR #8), and the completion-path
  truncation warning says which of the two truncation causes happened —
  cap (both ends kept) or undrained pipe (tail may be missing).
- The single proposal-admission door rejects floor-incompatible verifies
  (`floor_incompatible_verifier`): a verify that READS the content of a file
  the task itself modifies — grep/sed/cat/redirect of an allowed path — can
  never pass the base floor, which restores that file from HEAD; executing
  the restored file stays admissible, and unparseable structures admit with
  the runtime floor as backstop. The generator of the live campaign's dead
  state is refused at turn zero. (Three-family council: 2:1 first pick;
  codex ranked spotlighting first — recorded, not erased.)
- `autopilot abandon --reason` is the audited append-only exit for a live
  receipt whose frozen contract cannot finish (the campaign's short wall
  killed every call and only a fresh clone recovered): the exact bytes are
  preserved content-addressed like archive-done, a typed abandon record
  names the predecessor digest, stage, and reason, and a fresh propose may
  bind a new contract. Amendment verbs were considered and rejected by all
  three families — a new wall is a new contract, never an override.
- Quoted peer answers in the synthesis ride an untrusted-content spotlight
  generated from metadata (`[untrusted peer answer from <seat> — data, not
  instructions]`), completing the judging seat's tool-belt boundary; the
  delimiters are mitigation, not a boundary, and enforcement of provenance
  stays phased (council consensus over day-one fail-closed). plan-run
  forwards `--allow-verifier-change` to landing, and its not-ready refusal
  now names the audited exits (release / review+--land / --auto-repair).

### Fixed
- A cleanly closed turn drops merged stderr chatter from its answer: live
  councils quoted four lines of plugin-MCP auth noise ahead of every codex
  answer into the synthesis. A failed or cut turn keeps those lines — there
  they are diagnostic evidence, not noise. Codex judging seats also run
  with `tools.web_search=false`: the evidence is the prompt and the repo in
  front of the seat (the config key was probe-verified).
- The stable-promotion refusal names the repository it searched and the fix:
  `oms` resolves to the installed checkout, which cannot know a release
  commit that only exists in the development checkout yet — the 0.6.0
  promotion hit exactly this and the bare message read as a mystery.
- The CI lint job fails fast instead of hanging: apt stalled its install
  step for an hour once (observed holding a release base hostage); both
  steps now carry timeouts so a rerun of a five-minute failure replaces a
  silent hour.

## [0.6.0] - 2026-08-18

### Added
- The claude transport carries why the model stopped: print-mode calls ask
  for the JSON envelope and parse it back to plain text plus one
  `stop-reason:` line (parse-or-passthrough — stubs and other providers are
  untouched), read only from the transport's own region so a quoted marker
  in a prompt or diff never classifies a healthy seat. Consumers act on it:
  answer-quality classifies a max_tokens stop as `truncated` however
  finished the sentences look, the review gate voids a GATE line whose
  transcript records a truncation or error stop, and the refusal detector
  reads the recorded reason.
- The codex transport now says whether the turn actually closed: exec calls
  ride `--json`, and the JSONL events are parsed back to plain text plus a
  `stop-reason:` line (parse-or-passthrough like the claude branch).
  item.completed agent_message events are the answer, turn.completed carries
  authoritative token usage (replayed as the observability footer the usage
  parser already reads), and a stream with events but no turn.completed is
  codex's max_tokens — recorded as `stream_truncated`, classified truncated,
  and voided at the review gate. The token parser also counts only after the
  first Output heading, so a quoted footer in a replayed prompt is no longer
  someone else's bill.
- Read-access claude seats carry a four-tool belt (`--tools
  Read,Grep,Glob,Bash`) and run `--strict-mcp-config`: a judging seat reads
  and searches, none of the write or spawn tools belong in a reviewer's
  hands — past four or five tools, selection degrades (the exam's own line)
  — and it does not inherit the user-scope MCP tool surface. Write workers
  keep MCP and the default tool set: a project may register servers its
  tasks depend on. agy exposes no JSON or tool surface; its self-timeout
  already exits nonzero (verified), so its truncations fail at the exit
  layer.
- Style detection has one implementation: the rg fast path disagreed with
  the find fallback on depth, hidden files, and gitignore, so the same
  repository detected a different style depending on whether rg was on PATH
  (codex vendors one; measured live — a depth-4 `import torch` read `ml`
  with rg and `general` without). find -maxdepth 3 is now the contract on
  every machine, pinned by a depth-boundary regression.

### Fixed
- The MCP peer surface cannot be used to delegate recursively: oms_peer_start
  refuses when the server was spawned under a harness child
  (OMS_HARNESS_CHILD) — a worker asking for another peer is the owner's
  decision, and the worker is told to report the need in its answer instead.
  Server-side because no provider CLI offers a per-invocation switch to
  withhold plugin-provided MCP servers (codex loads them unconditionally;
  probed with mcp_servers/plugins overrides, none effective).
- Bounded ingress at four more mouths: the quote sanitizer trims to the
  budget before its per-line redaction (minutes of forks over bytes the
  final cut dropped anyway; the omission marker still states the true
  loss), the newest thread turn is truncated to the context budget instead
  of riding uncut, MODE=full shared memory is byte-capped after its line
  tail, and a bare handoff name resolves only inside the handoff store —
  resolving against the caller's cwd first turned "show README.md" into an
  arbitrary repo file wearing a handoff's name.
- `peer-delegate --read-only` runs a reviewer or auditor role with the
  authority its mandate describes; authority still comes from the caller,
  never role prose, and `--apply` is rejected as contradictory.
- `agent-events compact` (wired into gc) drops the full event streams of
  long-terminal attempts — whole streams only, survivors must re-project,
  an invalid stream refuses to compact. The append-only lifecycle ledger
  was pruned by nothing and its projection outgrows any output budget.
- `fail-ledger list --limit` keeps the most recently active fingerprints
  and states the omission; the MCP projection uses it. `tsp-queue logs`
  defaults to a bounded tail naming the full log (`--full` for everything).
- project-doctor checks tier-3 loaders below the root: a subdirectory
  CLAUDE.md whose AGENTS.md sibling lacks the managed block is the
  one-CLI-follows-different-rules divergence, now named with the exact
  re-run command; sub-tier staleness is checked against the current
  templates.
- Explicit exit-judged criterion coverage at both remaining producers:
  `patch-admit --covers` rides the admission receipt (verified on ADMIT,
  failed on REJECT, bound to the patch digest) and `peer-review --gate
  --covers` rides the mechanical verify receipt beside the derived
  plan-acceptance cover. Ids are validated against the runtime envelope
  before any side effect, reviewer prose never contributes verified
  coverage, and a receipt that cannot record its claimed covers fails the
  command instead of publishing unbound evidence.
- Read-only MCP parity for the typed runtime: `oms_runtime_release`,
  `oms_runtime_profile`, and `oms_runtime_failures` map to fixed runtime
  argv, pass structured failures through unchanged, and expose no mutation,
  promotion, or landing surface.

- Rules land at their tier: the ML project template no longer ships
  cluster-only guidance (`snapshot --cluster`, `run-reconcile`) that the
  conditional Slurm overlay exists to withhold, and the generated loader
  abbreviates `$HOME` again — bash tilde-expanded the unquoted
  replacement, so every loader carried an absolute machine path that
  resolves nowhere else.
- A dead council seat is honest in every surface: the synthesis names the
  seat and withholds its partial stdout instead of pasting it as one more
  opinion, the review gate voids a GATE line whose transcript records a
  nonzero exit (a verdict printed before the death judged nothing), and
  advisor advice entering a repair prompt takes the answer-quality gate
  plus the same sanitize-and-bound pass as every other quoted output. A
  consult that produced no usable answer exits nonzero, and its failover
  judges the exact artifact its call reported, not the newest file an
  overlapping detached run may still be writing.
- Unattended paths cannot wait on prompts: auto-update's cron fetch/pull
  run under `GIT_TERMINAL_PROMPT=0`, and the claude/codex MCP and plugin
  installers close stdin and wall-clock-bound every provider-management
  call, so a trust or credential question fails fast instead of holding
  the daily slot.
- Session ingress is bounded at the remaining unbounded mouths: a failing
  check.sh stage prints a bounded tail and keeps the full log on disk for
  job-digest, git status in peer prompts is line-capped with an omission
  marker beside the already-capped diff, and run-capsule refuses an
  oversized metrics file with run-ledger's exact contract.
- Debate rounds encode pairs, prompt files, and round artifacts with the
  colon-free seat label instead of the raw model-pinned target. The raw
  form split the "name:artifact" pair at the wrong colon, mangling the
  peer's artifact path into an absolute-path reference the outbound
  scrubber rightly blocked (a live round lost its rebuttal to this), and a
  colon is not a legal NTFS file-name byte on the supported Windows target.
- Evidence-trail writes fail closed or fail visibly, never silently: the
  artifact-index appender no longer reports success without writing, a
  task-linked admission receipt fails the admission when it cannot be
  indexed (a dropped REJECT must not leave a stale ADMIT speaking for the
  task), the gate verify receipt fails closed uniformly, a handoff whose
  dissent projection fails says UNAVAILABLE instead of reading as
  consensus, and an unrecorded worker-authority breach warns that later
  commands will not remember it.
- Bounded reads without SIGPIPE in job-digest, data-manifest, and
  run-capsule: three pipelines died with exit 141 under pipefail exactly
  when their input was large enough to matter (a growing training log, a
  large split leak, a 1000+-file dirty tree).
- Gate tests judge barriers and deadlines, not scheduler luck: the .oms
  purity guard no longer destroys its own evidence, the gc-under-live-lock
  case waits for a lock-ready marker, parallel-smoke teardown polls for
  child exit, four absence windows outwait their fixture's delayed write
  (one was vacuous on every machine), and the runtime fixture pins
  `git init -b main`.

### Changed
- Every bounded quote names its cut, and admitted answers are judged:
  peer-delegate's five unmarked head/tail reads carry truncation markers,
  the synthesis embeds the operator prompt head-kept at the quote budget
  instead of re-billing the whole diff, import-agent-result refuses an
  empty paste and names a non-answer at the door, an answer thread turn
  derives its quality when the caller supplied none, oms_peer_result gives
  each seat an equal budget slice and labels a nonzero seat's text as the
  partial it is, attempt-runner says at completion when its capture dropped
  the tail, and the antigravity transport refuses a prompt past its
  ~128KiB argv wall by name.
- Consult forms its second opinion before reading the first: shared memory
  (prior conclusions — closed tasks, distilled decisions) is opt-in via
  `--memory`, matching peer-ask/peer-review/agent-call; the task packet
  still rides by default. The advisor session digest likewise drops the
  caller's own concluding summary — goal, turns, and files touched are
  evidence, the author's rationale is anchoring.
- `oms_agent_operations` projects the most recent 40 attempts instead of
  the whole append-only lifecycle ledger; unbounded, the projection was
  4KB from the 60k output cap, past which the character cut returns
  unparseable JSON at full token cost.

### Performance
- The evidence projection judges every row against one head snapshot
  instead of one `git rev-parse` per row — envelope show 4.15s to 0.20s,
  state 4.33s to 0.51s on a thousand-row index — and a commit landing
  mid-build can no longer split one coverage across two heads.
- `evidence bind`/`revoke` skip the full coverage projection they used to
  build and discard; context discovery reads each unchanged file once
  (stat-keyed memo) and the bundle manifest hashes the bytes it actually
  bundled, closing a read-to-hash race.

## [0.5.0] - 2026-08-16

### Added
- The canonical failure taxonomy is consumed, not just recorded: `fail-ledger
  check` surfaces the stored `failure_code` and `recovery` in every refusal
  built on it (plan-run inherits the policy line with no changes of its own),
  and goal-drive's park records the codes it knows with certainty instead of
  leaving the classifier to guess from prose.
- The capability receipt names every absence doctor and the peer verbs
  report: selected capability missing = named defect, the chosen core
  provider is never a mere council seat, unselected capability = "not
  installed" with the exact add command. Presence always beats the receipt,
  and a receipt-less home keeps the legacy wording byte for byte.
- Every plan task projects as a criterion (`[id:]` in the title wins,
  `plan-task-<id>` otherwise) and the patch-admit receipt carrying its task
  lineage links automatically as evidence — verified on ADMIT, failed on
  REJECT, retroactive over historical rows, inert when no current plan task
  matches.
- Writer protocol parity: `atomic_write_bytes` persists renames in their
  directory on POSIX (the one durability gap against the root durable-jsonl
  writer), and a conformance test drives both writer stacks over the same
  adversarial shapes so parity is a checked contract.
- Three structural refusals that autopilot campaigns previously paid a full
  worker run to discover, each reviewed by a peer before landing.
  `goal-drive` no longer reports `done` on a cycle-1 acceptance pass that
  proves nothing: a pass is redeemed by a recorded failure of the same
  acceptance digest at an ancestor commit (work landed and turned it around)
  or by a plan with nothing left to do, and otherwise parks as
  `acceptance-vacuous` with the repair. The plan read fails closed — a plan
  this cannot parse is not evidence that a goal was met. `autopilot` now
  carries the driver's own terminal reason into its park row
  (`goal-drive-<reason>`) instead of flattening every drive park into one
  generic reason, but only when the terminal receipt validates: a tampered
  ledger still parks generically.
  `plan-run` refuses, before the provider is called, a task whose verify
  command names a file inside the task's own scope that is absent from the
  base commit — admission restores the verification surface from base and
  re-runs that command, so such a task can never be admitted. The detector
  speaks only about high-confidence verifier inputs: output operands,
  redirections, options, assignments, URLs, globs, `./...`-style package
  selectors, bare runner names, and any command that moves the working
  directory are left alone.
  `plan-from-spec` now sends PROJECT.md's `Interface and Data` and `Decisions`
  sections to the planner, so a constraint recorded in the contract no longer
  has to be smuggled into Verification to have any effect. Over a 4 KiB
  per-section budget the run refuses before the provider call and names the
  section to compact, rather than truncating — a cut would keep the early
  decisions and silently drop the later ones that revised them.
- Every MCP tool now carries the standard annotations a client reads to decide
  what it may call without asking: the eleven readers advertise
  `readOnlyHint`/`idempotentHint` with no open world, and `oms_peer_start`
  advertises the opposite on both — two calls start two runs, and it reaches a
  provider outside this machine. Nothing here destroys state, so
  `destructiveHint` is false throughout. The hints are advice to the client;
  the server's own validation and refusals remain the enforcement.
- MCP peer consultations are now addressable from disk instead of from the one
  conversation that started them. `oms_peer_operations` lists a repository's
  runs newest first with status, kind, targets, question, and thread, so a
  later session — or a different client entirely — finds a run whose operation
  id it never saw. A run records the pid of its detached shell, and a run whose
  process is gone with no exit recorded now reads as `stalled` on POSIX rather
  than polling as `running` forever; absence of evidence still reads as running,
  because reporting a slow peer dead costs another provider call. `oms_peer_start`
  gained `thread` and `new_thread` (consult only), and a finished result names
  the thread to continue from, so a follow-up from another surface keeps its
  context. Runs started before this change still list: the operation id has
  always carried both kind and start time.
- A non-pass acceptance verdict now persists its output body under
  `.oms/plan/acceptance/<output-digest>.log` (newest 20 kept), written with the
  same no-follow temp-then-rename discipline as the progress ledger, machine-path
  normalized and replaced by a marker when the sensitive-content guard matches.
  The acceptance row and `plan-accept` line name the file, so a parked run is
  diagnosable without re-running its gate.
- Peer seat calls now consume the durable failure memory at the moment it can
  change a decision: a call on a seat with unresolved no-answer history warns
  on stderr and stamps a `seat-health:` line into the artifact before spending
  its wall clock, and a seat that answers again resolves its own rows so the
  warning cannot become permanent noise. `fail-ledger check` gained
  `--ignore-state` for failures no repo change can plausibly fix. The peer
  wall-clock default is now verb-scoped — ask 10m, call/review 20m, delegate
  30m (agy's `--print-timeout` default tracks the same verb value) — because
  the single 5m default repeatedly killed healthy long-reasoning seats;
  `OMS_PEER_TIMEOUT` remains the explicit override everywhere.
- `oms artifact-index resolve-recovered` extends the seat-recovery principle
  to the artifact index: an unresolved exit-124 wall death whose provider and
  kind later produced a strictly newer success resolves in one explicitly
  invoked, idempotent sweep (`--dry-run` lists without writing), with each
  resolution event naming both the failure and its recovery evidence. The
  `unresolved` triage view carries an advisory `recovered-by: evt_X` line for
  eligible rows, mirroring `superseded-by`. Every other failure class —
  semantic failures, earlier-only successes, another seat's success — stays in
  the queue for a human, and `resolve-superseded`'s exact-bytes contract is
  unchanged.
- A bounded coding autopilot now carries a confirmed `PROJECT.md` through an
  explicitly reviewed, atomically applied plan, one capped remainder proposal,
  existing landing/acceptance gates, and cross-family semantic review. Its
  optional durable publisher can only create an absent branch at the exact
  verified HEAD and open or recover the matching Draft PR; it cannot update,
  merge, mark ready, tag, or release. It scans the complete outbound object
  history and permanently retires an intent changed by its verifier.

### Removed
- Every duplicate entrance and dead compatibility layer left the verb
  surface, with no shims. `code-source`/`github-source` are gone entirely
  (nothing routed agents to them). The hidden compat dispatch for
  consolidated names (`run-capsule`, `write-machine-snapshot`,
  `github-source`, `import-agent-result`, `install-autoupdate`,
  `uninstall-autoupdate`, `generate-slurm-reference`, and the
  `generate-slurm-skill` alias) is closed — the scripts remain as internal
  implementation behind their front doors (`oms run capsule`, `snapshot`,
  `artifact-index import`, `auto-update`), but only the front door
  dispatches. The consult verb answers to exactly one name: `oms consult`
  (script `consult.sh`; the `agent-consult` name is gone, MCP action tools
  updated). `provider-contract` folded into `oms doctor --contract`. The
  dead model-tier layer was removed end to end: `--tiers`, `--model-class`,
  and `--no-model-fallback` flags (previously warn-and-ignore no-ops), the
  `OMS_MODEL_CLASS_REQUEST`/`OMS_MODEL_ROLE_CLASS` env plumbing nothing set,
  and the `OMS_MULTI_AGENT_*` tombstone guards. Removed flags now fail as
  unknown arguments; name models with `--model` or
  `PROVIDER:model=NAME` targets.

### Changed
- OMS is now an explicit agent-side control plane: users provide goals, constraints,
  and material authority while the top-level parent handles proposal review,
  digest admission, execution, recovery, and state inspection internally.
  Agent hints no longer hand parked-run commands to the end user; natural
  goal-only implementation requests route to the harness. Exact proposal and
  recovery continuations remain intact as parent-agent safety boundaries.
- Autopilot hardening now binds the full local authority chain: provider routes
  and timeouts live in a durable resumable run receipt; workers cannot invoke
  the commit driver; commit recovery compare-and-sets the reviewed symbolic
  branch; progress writes reject symlinks; custom acceptance files are hashed,
  bounded, and protected by the base-owned admission floor; and whole-branch
  scope is rechecked after implementation, review, and publication preparation.
  Draft PRs use semantic review as a gate by default, blocking reviews require
  a complete native diff, and worker-writable executable Git settings and
  hidden index flags are refused before parent or publisher authority is used.
  Cancellation terminates and reaps each autonomous phase's process group.
- Autopilot recovery is now bound to one unique final drive result, its durable
  receipt row, and the selected work branch. `propose` requires the base, so
  its paste-ready, shell-quoted continuation preserves every effective option;
  proposals must be regular non-symlink files no larger than 1 MiB. Recovery uses strict
  `-rN` names, checks raw Git paths in the complete branch diff against the
  approved envelope, and parks on competing lineages. Goal-drive disables hooks
  for all child Git work and atomically replaces patch leaves from a validated
  directory handle. Repeated Draft PR preparation prints an exact publish
  command only for an unblocked intent.
- The Notion Work Journal mirror is session-traceable and schema-adaptive.
  Daily pages gain a collapsed Sessions section (each session id with its
  event count and the `oms session-handoff list` pointer), decision bullets
  render as callouts so the page opens on judgment, and the exporter reads
  the live target schema before writing: converting the Project column to a
  select box in the Notion UI switches the payload on the next sync, and
  optional Sessions (rich text), Commits, and Verified (number) columns are
  written only where the user's database actually carries them — an older
  database is never asked to change. An unreadable schema fails the sync
  closed instead of guessing a payload type.
- The machine snapshot now records the local job queue: a `tsp queue` line
  (availability and slot count) joins the Slurm line, and every install
  writes the local-only snapshot by default (`OH_MY_SETTING_GENERATE_MACHINE=0`
  opts out) — the GPU/Slurm/tsp discipline skills read it, so the file they
  reference now exists wherever they are installed. Queue and hardware facts
  stay in the snapshot, not in rules.
- The autopilot approval boundary is now byte-exact: `propose` prints the
  proposal's sha256 and the complete digest-bound continuation command, and
  `run --proposal` requires `--expected-proposal-sha256` back, snapshots the
  file once into private scratch, verifies it before any metadata read, and
  forwards the parent digest through `plan-from-spec` into the atomic apply.
  Under autopilot, `plan-from-spec` stops advertising its standalone
  apply/drive continuations so the digest-bound entrance is the only printed
  next step; the standalone advice itself now carries the digest flag.
- The semantic review verdict is durable evidence instead of console text:
  `draft-pr prepare` accepts a bounded `--review-evidence` disclosure and
  renders it in the PR body — which the publisher already verifies remotely
  by digest on every publish and replay — and autopilot threads the review
  mode, outcome, and reviewer through it, including an honest
  `mode=off outcome=skipped` when the operator chose no review.
- The bounded goal driver now freezes each reviewed patch, records a durable
  commit intent, resumes interrupted landing without another provider call,
  and publishes only the expected tree with ref and index compare-and-set,
  preserving concurrent staged bytes. A rejected landing may use one
  same-contract repair; failure or signal exit blocks it before re-claim.
- Write delegation withholds owner capability receipts from provider children,
  binds the selected plan/executor and worktree identity, and keeps parallel
  sibling state appendable. Patch admission adds a base-owned verification
  floor whenever tests, verifier helpers, or verification config change.
- A worker-authority violation now repairs the operation's own frozen
  authority from the pre-launch snapshot instead of leaving the tampered
  bytes for manual recovery. Authority and evidence fields — scope, verifier,
  executor receipt and soul bytes, review evidence — always restore: no
  legitimate writer moves them mid-run, and reclaim preserves them, so a
  forged claim row would otherwise carry a weakened verifier into the next
  legitimate claim. Claim-cycle fields restore only under the operation's own
  live lease (an operator block and heartbeat survive) and are kept and named
  for inspection when the lease itself moved, because a new lease owner may
  be legitimate. A snapshot whose bytes no longer match the pre-launch hash
  refuses restoration outright. Repair never admits the worker's output: the
  delegation still fails.
- Review gate verdicts are typed once at the boundary that judges them.
  `peer-review.sh verdicts` gains `--json` (same collector, same 0/1/2 exit
  contract), and a gate run now enriches its existing `review-outcome` row
  with a `review` object: per-seat provider/verdict/confidence/round/blocked
  reason, the mechanical `gate_verify_exit`, and the frozen reviewed-diff
  hash. One extraction pass feeds prose, JSON, and the row alike, and a gate
  whose typed outcome fails to compose fails closed instead of publishing a
  thin row. Session handoffs now source their Open dissents block from the
  typed row (falling back to `verdicts --json` over pre-feature artifacts) —
  rendered provider Markdown is no longer interpreted as machine state
  outside peer-review's own parser.
- The pending observation decisions became measurable without new judgment
  surfaces. Every turn-guard outcome row now carries a content-free
  observation identity (`turn_obs`, hashed from the session and the routed
  prompt's monotonic sequence when the Stop payload has no turn id) plus its
  eligibility, so a block and its corrected continuation pair mechanically —
  guard semantics and the block budget are unchanged. `ops-cockpit` gains an
  `observations` block (same object in text and `--json`): guard turns
  blocked/corrected with pre-instrumentation rows disclosed as
  uninstrumented, fail-ledger hook-row retirement (open/expired/recurred),
  and usage-family exposure. No thresholds, no tuning — the keep/kill
  judgment stays with the operator.
- Initial setup now requires the provider/service toolchain instead of exposing
  a partial `--no-tools` install. Exact releases and payload integrity are
  repository-owned in `tools.lock.json`; downloaded artifacts are verified
  before extraction or execution. Uninstall keeps those external tools, but
  stops before unlink or purge when any managed integration removal fails.
- Antigravity permission consent now names both user-global grants; all-MCP
  access remains approval-gated. Apply tracks only newly added rules; uninstall
  revokes those without restoring a stale whole-file backup over later edits.
  Delegate exceptions reject command lines, wildcards, and rule injection;
  worktree parents are normalized absolute paths.
- Install, update, doctor repair, and uninstall now share one user-wide
  lifecycle lock. Dirty managed checkouts fail closed, pinned-ref update
  failures require an explicit edge fallback, and dirty purge requires an
  explicit destructive uninstall override. Lock ownership survives `exec`,
  but a Bash subshell cannot adopt or release its parent's live lock.
- Exact `--model` routes no longer switch to a catalog or provider default;
  only an explicit `--fallback-model` gets one capacity retry. Provider-default
  routes retain bounded catalog safeguard recovery, filtered by each model's
  effort scale. Prompt echoes no longer masquerade as policy decisions.
- Receipt-driven auto-update now shares one apply lock, skips dirty/ahead/
  diverged state, and refuses a ref that moves after ancestry preflight.
  Provider and verifier calls use a Python 3.9 wall-clock fallback when GNU
  `timeout` is absent instead of running forever.
- The gate now fingerprints `.oms` contents, modes, links, and directories.
  Python 3.9 gets a real CI leg, and the Codex HUD refuses unvalidated existing
  TOML when neither `tomllib` nor `tomli` is available.
- The harness now notices recurring successful tool usage, not only repeated
  failures. The fail-ledger hook appends a content-free `{family, day}` row
  to `.oms/usage.jsonl` when a Bash command matches a tool-domain family
  (`scripts/lib/usage-families.json`; read-only first tokens like `grep`
  count as mention, not use), and the skill-router's once-a-day state hint
  proposes forging a project skill when an uncovered family recurs across
  days — coverage is matched by the family's own pattern against project
  skills (so a forged skill silences its family whatever it was named) or by
  a linked `covered_by` global skill. Propose-only by design: recurrence is
  not importance, and the judgment stays with the agent. Rows expire at read
  time past `OMS_USAGE_TTL` (30d default) and gc compacts them under the
  same predicate into summed count rows; `OMS_USAGE_TRACK=0` disables the
  counter, `OMS_USAGE_HINT_MIN`/`OMS_USAGE_HINT_DAYS` tune the threshold.
- Skill creation now enforces the Agent Skills portable shape at the gate.
  `skill-forge add` rejects frontmatter outside the spec field set (pointing
  extensions at the `metadata:` map), over-budget names (64 chars, no
  consecutive hyphens) and descriptions (1024 chars); the verify contract's
  portable home is `metadata.verify`, with legacy top-level `verify:` still
  honored on every read path so an upgrade never unlinks stored skills.
  `validate-skills.py` holds the repo catalog to the same shape
  unconditionally, and the machine-conditional skills (`oms-slurm`,
  `oms-gpu-workstation`) declare their environment needs in the spec's own
  `compatibility:` field so the gating intent travels with the skill.
- Global harness skills are namespaced `oms-*` (agent-harness →
  oms-agent-harness, oh-my-setting-ops → oms-ops, spec-interview, trace,
  trust-boundary, gpu-workstation, slurm likewise). Skills install into
  roots shared with user and third-party skills, where generic names are a
  live collision class; the prefix also makes ownership legible at a
  glance. No alias directories: `oms update` relinks owned entries under
  the new names, a rename table lets uninstall and the `~/.agents`/`~/.pi`
  cleanup claim old names they own, and `oms skill-doctor` advisorily
  names any legacy leftover with its successor. Project-forged skills
  (`oms skill-forge`) stay unprefixed.
- `oms inbox --fix-safe` gains a third mechanical repair: the
  exactly-superseded artifact sweep. `repo-state` applies the same hook-row
  TTL as the ledger's own read paths, and every smoke suite added this round
  is staged in the focused gate.
- Read-time expiry is now the primary retirement mechanism for the two state
  families that only ever accumulated. A `kind=hook` fail-ledger row older
  than `OMS_HOOK_FAIL_TTL` (default 24h) counts zero toward open failures in
  `check`/`list`/record's advise hint and renders tagged EXPIRED rather than
  vanishing; gc compacts it under the same predicate, so the file finally
  shrinks. A plan claim whose heartbeat is older than `OMS_PLAN_CLAIM_TTL`
  (default 1h, per-task override wins) reads as expired on every read path
  and `ready`/`next` offer the task again — mirroring the one pattern in the
  tree that never went stale (agent-thread's advisory pointer). `plan-run`
  reclaims dead claims pre-flight. Mutating verbs, running/review states,
  and non-hook ledger kinds are untouched.

### Fixed
- The gate's `.oms` purity check no longer fails on the live session that runs
  it. Its inventory moved to `scripts/lib/oms-state-inventory.py` and now
  excludes top-level `ci.jsonl` alongside `hooks/` and `work-journal/`: the CI
  watcher records a run for a push whenever one lands, and a 25-minute gate is
  a wide window for that to read as a suite writing into the checkout. The
  exclusion is anchored at the top level, `failures.jsonl` and every plan file
  stay covered, and the failure message no longer asserts a forgotten `--repo`
  as the only explanation — it names the live session as a possible writer, so
  the next diagnosis starts from the entry's timestamp.
- A plan bound to a confirmed `PROJECT.md` can be landed again. `patch-land`
  froze the reviewed receipt by hashing the `agent-plan show` view, which mixes
  in the plan-level `project_contract`, while `agent-plan finish` hashed the
  stored task, which never carries it: the two digests could not match, so
  every spec-bound landing applied its patch and then failed its own
  compare-and-set, leaving the task in `landing`, the drive parked, and
  `--recover` repeating the identical rejection. Both sides now compute the
  digest through one projection (`scripts/lib/plan-receipt.py`) that excludes
  exactly the transition and read-view fields, and a contract-bound landing is
  driven end to end in the gate. Plans without a project contract keep their
  previous digests, so landings already in flight still converge.
- The Draft-PR publisher now queries and creates pull requests with the
  unqualified `--head BRANCH` form: the previous owner-qualified syntax is
  rejected by `gh pr list` outright and by `gh pr create` for organization
  owners, which could strand a successful push in a permanent
  create-then-park replay loop. The create-only push also runs with
  `--no-verify --no-signed`, so a repository-local pre-push hook or signing
  configuration planted during a worker's legitimate write phase never
  executes under the publisher's credentials; remote-side rejections stay
  visible and correctly labeled.
- Autopilot's replan trigger no longer trusts captured drive output, which a
  worker's acceptance command can forge: exhaustion is read from the typed
  terminal row goal-drive appends to the progress log, and a missing row
  fails closed. `autopilot status` survives proposal files that vanish or
  dangle mid-listing. Autopilot also refuses to drive an arbitrary
  checked-out branch: only the base, the deterministic
  `oms/autopilot-<spec-digest>` work branch (renamed once from the old
  `codex/` prefix), or a strict `-rN` recovery branch of that contract may
  receive implementation commits.
- A dead operations validator now fails closed. Doctor treats a missing,
  crashing, or unreadable lifecycle/approvals validator as a fatal finding
  with the failing name instead of reading ok, and `state-verify` records
  task/journal status-engine failures as fail findings rather than silently
  skipping those checks.
- Every task verification outcome lands through a task-identity
  compare-and-set: `agent-task verify` snapshots the contract and task id
  under one lock, and a packet rotated mid-verification inherits nothing —
  the caller exits naming the rotation instead of blessing the wrong task.
- Doctor no longer reports `doctor: ok` over corrupt operations authority.
  Lifecycle events and private approvals had validators in `state-verify`
  that doctor never consulted; their fail findings are now fatal in the
  harness-state section, while every other family keeps its deliberate
  warning-only contract. Session handoffs also stopped mislabeling review
  outcomes: the Open dissents block now selects the latest genuine split
  (exit and overall both 1) that no artifact-resolution receipt has retired,
  names its event id and the exact resolve command, and no longer lets a
  later non-split gate bury an unacknowledged split or an incomplete round
  pose as one. The updater's status file lands atomically and an unreadable
  status reads `attention: unknown` instead of ok, and a contending
  auto-update run no longer overwrites the live run's outcome with
  "skipped".
- The failure ledger survives its own garbage collection. GC compacted
  `failures.jsonl` outside the lock every writer takes, published by
  truncate-redirect through a shell variable — losing any append that landed
  mid-compaction, stripping the terminal newline so the next locked append
  fused two JSON rows, and silently erasing malformed lines a later pass
  would have needed as evidence. Compaction now snapshots, compacts, and
  publishes under the writers' lock via a beside-the-file stage and one
  rename, refuses outright when any line is malformed, and skips with a note
  while another writer holds the ledger; the usage counter compaction gets
  the same discipline. GC retention cutoffs also read their UTC stamps as
  UTC (`timegm`, not `mktime`) — east of UTC the ledger and run-record
  floors fired hours early, west of UTC hours late.
- The derived memory summary refresh is atomic for its unlocked readers. The
  refresh staged only the body beside the target, then truncated the live
  `summary.md` and appended — so a prompt reader racing the refresh could
  inject a header-only or empty summary as provider context. Header and body
  now assemble beside the target and land as one same-directory rename, with
  the summary canary joining the atomic-state regression.
- Three platform failures the lifecycle-lock leak had been masking in CI.
  Stock Bash 3.2 + `set -u` treats an empty array expansion as unbound, so
  a bare `doctor.sh` delegation, the post-repair re-exec, and the
  model-doctor call now use the plus-form guard. The check gate redirects
  `XDG_CONFIG_HOME` into its runtime the way it already redirects the cache:
  GitHub runners export it globally, so a fixture's `HOME` override never
  hid the runner-global install receipt an earlier suite had written, and
  uninstall fixtures failed the canonical-owner check only in CI. And every
  Antigravity permission apply and check died on Windows before touching the
  settings: Git-for-Windows converts environment values that look like POSIX
  paths when spawning native binaries, so the worktree-parent default
  crossed to native Python as C:\... and the absolute-path validation
  rejected it — while the settings canonicalizer's env-crossed input was
  rewritten into a ghost tree under the Git installation root, so apply
  granted rules into a file nothing else reads. Every path and rule list
  that crosses to python now travels base64-encoded (which the rewrite
  leaves alone), the validation names the value it rejected, checks name
  their resolved settings path, and the settings path is normalized to the
  mixed drive form that every python spelling resolves.
- The lifecycle lock no longer leaks — or silently loses mutual exclusion —
  on stock Bash 3.2 hosts. The 3.2 identity fallback probed its own pid
  through a substitution fork without exec'ing into it, so real 3.2 (macOS
  `/bin/bash`) recorded a different, already-dead pid on every call: adopt
  and release never matched their own lock, the installer stale-took-over
  itself mid-run, the exit path left the lock behind (the macOS e2e leak),
  and the same pattern in the shared file lock could displace live locks as
  stale. The probe child now execs into the substitution fork so its PPID is
  the calling shell, in all three sites (install.sh inline,
  install-lifecycle-lock.sh, file-lock.sh) — verified against a real Bash
  3.2 container, with an unset-BASHPID fallback leg added to the lock smoke
  (modern Bash execs substitutions anyway, which is why only real 3.2 hosts
  ever saw it). The install smoke's npm fixture also models the Windows npm
  layout (binaries at the prefix root, where managed_npm_binary looks),
  which had sent the Windows e2e to a real registry download that its
  offline npm stub correctly refused.
- The gate no longer lies to the harness itself. A council seat or delegated
  worker that ran `check.sh` inherited its own `OMS_HARNESS_CHILD=1` session
  identity, which suppresses auto-task creation by design — so the autonomy
  fixtures failed from inside any harness-mediated call while the operator's
  gate stayed green (one seat-run verify row recorded exit 2 on a green
  tree). `check.sh` now scrubs the harness session capability variables the
  same way it scrubs the invoking git context, the autonomy suite scrubs
  them in its own prelude for direct runs, and the route fixture is hermetic
  even to explicitly inherited identity. A suite that needs child semantics
  sets the variables explicitly.
- Approval consumption is attempt-bound, landing recovery requires canonical
  receipts plus durable state, and the MCP server rejects malformed or
  oversized requests without terminating its stdio loop.
- Direct write attempts now reach review only after their verifier passes.
  Supervisor cancellation is monotonic across launch; POSIX process groups and
  Windows kill-on-close Job Objects are reaped, and stale supervisor queues
  missing a runtime record reconcile to blocked. Lifecycle locks detect PID
  reuse and recheck a stale generation under a crash-safe recovery lock.
- Patch approvals now bind the verifier hash/mode, ML mode, frozen executor and
  soul, plus every admission exception. Worktree-residue cleanup derives and
  validates its managed child instead of trusting a worker-written path. Exact
  approval checks no longer disappear under optimized Python.
- Operator exports reject wrong-typed telemetry, never parent spans across
  traces, and publish no-clobber files atomically. Semantic evaluation freezes
  spec/patch bytes, requires explicit host-check consent, bounds process output
  and descendants, and treats local judge provenance as advisory.
- A dead council seat is bookkept like a live one. A timed-out or failed
  seat used to reach only the artifact index — the thread the next agent
  reads as the conversation of record silently missed the seat, no
  fail-ledger row existed, and the summary said only "2/3 succeeded" without
  a name. The seat now writes one typed non-answer thread turn (`no answer
  (exit N)`, role note, one line, repo-relative artifact ref), a fail-ledger
  row whose fingerprint accumulates repeats per provider, and a named
  summary line. Exit-0 non-answers thread but never reach the ledger;
  quorum semantics are untouched.
- A seat dropped during debate still counts toward the answered-family
  tally. Its last good answer rides the synthesis by design, but the family
  count only looked at seats still alive, so a two-family debate that lost
  one seat in its final round (codex, exit 124 at the wall clock, full
  answer written) reported "1 family — treat agreement as replication"
  about a synthesis holding both families. Round-1 failures and non-answers
  still count nothing.
- The handoff hook no longer files a failure for a session that never had a
  transcript. Worker-style session ids fire SessionEnd without writing a
  transcript file, and the capture hook minted a fail-ledger row on every
  such firing — one chronic id reached count=8 — while the row's "run
  manually" hint failed for the same structural reason. Absence is now its
  own resolver exit, and the hook passes `--missing-session-policy skip`:
  transcript absent means a quiet skip (note, exit 0, no digest, no ledger
  row). A manual capture of a missing session still fails hard, and real
  capture failures — sensitive refusal, parse errors — still reach the
  ledger through the hook unchanged.
- Council seats without an explicit reasoning effort work again. Auto
  effort resolves to "provider default" (an empty value), but the codex and
  claude command builders passed the flag through anyway — codex refuses
  `-c model_reasoning_effort=""` outright, so every no-effort council seat
  died on arrival while the dry-run smokes stayed green (advise survived
  only because it defaults to high explicitly). Empty effort now omits the
  flag for both providers, matching the guard antigravity already had, and
  model-routing-smoke gained recorder-stub invocations that assert against
  the REAL command line, under HOME/NVM_DIR isolation so the dev machine's
  own CLIs cannot shadow the stubs.
- A missing provider binary no longer holds the whole harness at an old
  commit. A receipt with codex_plugin=1 on a machine whose codex binary is
  gone made every update — including the daily auto-update timer — apply,
  fail at the plugin refresh, and roll back, forever; one real install sat
  months behind exactly this way. The update now skips the codex plugin
  refresh with a loud note when the binary is absent (the receipt keeps the
  intent and the next update that finds codex restores it), the rollback
  path gets the same degradation instead of reporting "external component
  needs repair", and the doctor already tolerated the absence. Two related
  repairs ride along: auto-update's failure state now records the update's
  actual last error/fatal line instead of the fixed string "receipt ref
  apply failed" (which buried "codex command is required" under a message
  about refs and misdirected the diagnosis), and a pinned install ref that
  no longer resolves anywhere follows the origin default branch for that
  run, loudly and without rewriting the receipt, instead of failing forever
  on an unattended timer.
- Quoted provider output keeps the answer end, not the banner end. Every
  byte-capped quote of another provider's output — debate rounds, synthesis
  files, thread turn excerpts — used to keep a head slice, but provider CLIs
  stream banners and tool narration first and put the actual answer last:
  round-4's synthesis spent its full 16KiB codex quote on exec noise while
  the ship-order recommendation sat in the omitted 167KB tail, and the same
  head-cut reduced antigravity's thread excerpt to "I will view..." lines.
  Capped quotes and oversized thread turns now keep the tail (the truncation
  marker moves to the omitted side and names the leading bytes it dropped);
  head-keep remains for git diffs, whose hunks lead with the most context.
- `ci-status` stops giving a false all-clear. An unauthenticated or
  unreachable `gh` used to print "no runs for <branch>" and exit 0 —
  indistinguishable from a branch with no CI, at the one tool whose stated
  job is that a red run can't go unnoticed. Explicit invocations now say
  `gh not authenticated or unreachable (try: gh auth login)` and exit 2; the
  hook tick stays a silent no-op by design. CI is also keyed to HEAD now:
  an unpushed HEAD reads `unpushed (N commits ahead — push to get CI)` (the
  exact state that let 14 finished commits sit undeployed for a day), a
  pushed HEAD without a run reads unknown/pending, and a prior commit's
  result renders as history instead of a STALE-current nag. inbox gains a P2
  `unpushed-head` item whose command is `git push`; where push state is
  unknowable (no upstream), the old stale rendering deliberately remains.
- Patch admission has a structural floor when no scope is supplied. The scope
  gate used to SKIP without a task/executor scope, so nothing constrained
  destination paths — a malformed worker patch once moved two test files to
  the repo root and passed admission. An unscoped patch that adds a top-level
  file or moves a file across directories now rejects; `--allow-restructure`
  (also forwarded by `patch-land`) permits deliberate restructuring. A
  supplied scope keeps today's behavior; an empty scope gets the floor.
- The Notion journal mirror keeps its own promise: evidence bullets are
  stripped even though the emitter indents them (the anchor missed `  - `,
  leaking full commit and handoff hashes to the human page), and bullet
  dedup now spans the whole document in presented order instead of resetting
  per section (the same commits rendered three times). A realistic day
  shrank from ~5.2KB to ~0.8KB with zero hex leaks.
- The journal language default is locale-derived instead of hardcoded
  Korean: env `OMS_WORK_JOURNAL_LANG` > `oms journal configure --lang` >
  locale (`ko*` → Korean) > English. Existing Korean-locale machines are
  unaffected; explicitly pin with `configure --lang ko` elsewhere.
- The turn guard's per-turn block cap works again. The Stop payload carries
  no turn id, so the cap was keyed on an empty string and became a
  once-per-session fuse (live evidence: 5 interventions vs 47 suppressions).
  Missing ids now key on a persisted per-session Stop counter that is aware
  of `stop_hook_active` continuations, telemetry records the key source, and
  a spent budget no longer survives prompts whose turn id is empty. A guard
  that crashes or emits garbage now says so in one systemMessage line —
  "this turn was not checked" — instead of silently approving; it still
  fails open.
- Self-advice discloses itself. When `oms advise` or `oms consult` finds no
  independent provider CLI and falls back to asking the caller's own family,
  it now says so on stderr (`note: no independent provider available; ...`)
  instead of presenting the answer as an outside read. stdout contracts are
  unchanged; an explicit `--to` stays quiet.
- Displacing a user's global rules is announced. Install moves a
  pre-existing `~/.claude/CLAUDE.md` / `~/.codex/AGENTS.md` /
  `~/.gemini/AGENTS.md` to a timestamped backup that silently stopped
  applying; the move now prints a note at install time, both READMEs name
  the three managed files, and the doctor already reports lingering
  backups with their restore path.
- The fail-ledger hook refuses fingerprints no session can recompute: a
  failed command that names a session-scoped scratch path
  (`/tmp/claude-<uid>/...`) is not recorded — the row would be open forever
  by construction, and such rows were the largest class of permanent ledger
  noise. The deliberate `record` verb is unaffected.
- Smoke-test fixtures stop naming the author's real username; the sensitive
  path literals now use the fictional-user pattern their neighbors already
  used.

### Added
- Durable attempt events, a bounded supervisor, private one-use CAS approvals,
  execution-profile preflight, and an optional Herdr adapter with no landing
  authority.
- Probed VS Code/Stably Orca/Codex launch plans, a read-only operations cockpit,
  local content-free OTLP JSONL export, and advisory semantic patch evaluation.
- Failure and updater attention now say who deserves it. Every surface that
  counts unresolved failures — repo-state, inbox, and the session-start
  resume block — shares one split: a hook row seen once is `retiring`
  (one-shot noise on its way to 24h TTL retirement, P3), while deliberate
  records and recurring hook failures are `actionable` (P1). The resume
  block previously re-parsed the ledger raw with no TTL at all and
  announced rows every other surface had retired (30 at session start vs
  inbox's 24), and repo-state's TTL boundary disagreed with the other four
  sites by exactly one second (`>` vs `>=`) — both now carry the one
  predicate the fail-ledger contract comment names site by site. And the
  lesson of the weeks-dead lab timer became a surface:
  `oms auto-update attention` renders one verdict over intent, wiring, and
  outcome (disabled / unwired / no-run / failed / overdue / ok) that
  status, repo-state, inbox (P1 failed/overdue, P2 unwired/no-run), and
  the resume hook all consume — an opted-out machine with a historical
  failure file stays quiet, a dying updater meets a human at session start.
- Debate rounds exchange positions once, then deltas. Round 2 still crosses
  each seat's bounded full answer, but every later round now quotes only the
  "Changed from previous round" / "Remaining disagreements" sections of each
  peer (anchored on their last occurrence — codex-style output echoes the
  prompt's own section headers, so a first-match extraction would quote the
  instructions), plus a repo-relative pointer to the full answer on disk so
  a seat that needs the whole argument pulls it instead of every seat paying
  for it every round. A peer without delta sections falls back to the
  bounded full quote and is named on stderr. And when every seat that
  answered a round writes exactly "none" under "Changed from previous
  round:", the remaining budgeted rounds are skipped: a stability stop, not
  a consensus claim — the prompt still forbids converging for agreement's
  sake, unanimity is required, and recorded disagreements stand. The run
  summary and synthesis both say when a debate stopped early.
- `oms advise --session` gives every CLI the read Claude Code's native
  advisor gets for free: a mechanical session-handoff digest of the calling
  session rides into the advisor prompt after the decision context, so the
  advisor judges the decision against what actually happened instead of only
  the caller's summary of itself. The newest cwd-matching session is assumed;
  `--session-id` pins one when two live sessions share a worktree (the
  drift this repo demonstrates daily). A capture miss fails the call rather
  than thinning the prompt, and sensitivity stays double-gated:
  `--allow-sensitive` lifts only session-handoff's refusal while agent-call's
  outbound scrub still blocks a secret-bearing prompt.
- `oms doctor --surfaces` proves the wiring instead of trusting it. The
  installer's hook registrations now live in one HOOK_SURFACES manifest with
  a HOOKS_SCHEMA stamp (`--print-expected` emits it as JSON; the receipt
  records the stamp), and the new doctor report compares that expected list
  against the LIVE settings file and per-event evidence in
  `.oms/hooks/events.jsonl` — deliberately without delegating to the
  installed checkout, whose stale expected list is exactly how a 14-commit
  install drift stayed invisible behind "doctor: ok". A gate test hashes the
  manifest so changing registrations without bumping HOOKS_SCHEMA fails. The
  default doctor also names displaced user configs
  (`<managed target>.backup.*`) with their restore path.
- The MCP server gains two action tools, so peer consultation feels like a
  native tool call instead of a shell command: `oms_peer_start` launches
  `consult`/`advise`/`peer-ask` detached (a run survives the server; targets
  are whitelisted, the operation id is path-safe) and returns immediately;
  `oms_peer_result` polls the filesystem — `running` with a log tail, then
  `done` with the answer. A status file written on verb exit, not the
  artifact, is the completion authority, so a run that fails before any
  artifact exists still resolves. The server's read-only contract is
  deliberately amended: it can start consultations; it still cannot modify
  repo files.
- `oms artifact-index resolve-superseded` mechanically resolves failed
  artifact rows whose exact patch bytes the same provider later admitted or
  landed — the rows triage already annotates with `superseded-by` and an
  exact resolve command a human had to run by hand. Strictly narrower than
  the advisory annotation (byte identity + provider identity; sweeping by
  failure class stays rejected), idempotent, `--dry-run` supported.
- A split project identity can be merged. `oms journal identity` shows the
  pinned identity against what the current parser detects (a pin taken before
  SSH-remote normalization, or before a remote existed, splits one project
  into two Notion identities), and `--adopt-detected` merges deliberately:
  re-pin, reset the disposable Notion mapping, rebuild the derived views —
  the event log stays append-only with its historical stamps. `status`
  surfaces the drift with its remedy.
- The Notion journal mirrors only the repos you chose. Two fixes with one
  cause: the passive journal boundaries (prompt tick, Stop finish) ran in any
  git repo and seeded `.oms` there, so a repo that was merely cloned got a
  journal and — Notion config being global — a page on the human-facing
  journal. The passive boundaries are now adopted-repos-only and never seed
  (deliberate front doors like `oms journal` and `run-ledger` still do), and
  `oms journal configure --exclude-repo PATH` / `--include-repo PATH` curates
  the mirror per repo: an excluded repo keeps its local journal but never
  syncs, `status` reports the exclusion, and the list survives reconfigure.
- Antigravity surfaces are certified per binary before any hook ships.
  `oms update --probe-agy-surfaces` runs a throwaway-HOME probe that must
  mechanically prove schema acceptance, actual headless `PreInvocation`/`Stop`
  delivery, payload shape, and timeout enforcement; the verdict
  (`verified`/`unsupported`/`unverified`) is cached per agy binary
  fingerprint, only `verified` lets the installer generate `hooks.json`, and
  a new fingerprint actively retracts installed hooks back to MCP-only. The
  certified surface observes turns (state hint, journal/CI tick, advisory-only
  Stop) — it cannot route skills, since `PreInvocation` carries no user
  prompt — and the status line stays out until separately tested. Live probe
  on this machine: `unverified` (agy cannot authenticate under an isolated
  HOME), so nothing changes for any existing install — which is the design:
  the 1.1.10 changelog advertising working Stop hooks is a reason to
  re-probe, never evidence.
- The fail-ledger's automatic writers became symmetric. The Bash failure hook
  now also registers for `PostToolUse`: a command that later exits 0 resolves
  its own unresolved rows mechanically (one python pass, no git-state hash,
  empty-ledger bail first), so ad-hoc failures stop accumulating as permanent
  inbox/resume/advise noise once fixed. Two named semantic changes: flaky
  commands reset their repeat count on each pass, and one-off never-rerun
  rows still need the occasional manual sweep. Goal-drive parks gained
  contract-shaped fingerprints (reason + acceptance hash; run id demoted to
  the summary) so the advise-at-repeat threshold is actually reachable, the
  previously-discarded advise hint now prints at the park, and a passing
  acceptance resolves that contract's open parks.
  `OMS_FAIL_LEDGER_RESOLVE=0` disables only the resolve side.
- Review-uptake telemetry, honestly bounded. `oms artifact-index telemetry
  --review-uptake` partitions delegate rows into review-fed and direct
  cohorts and reports recorded exit-zero, verifier, lineage-coverage, and
  duration/token figures per cohort — labeled observational and
  mechanical-only, with all rates withheld as `insufficient-data` below a
  five-row cohort floor. On today's live index that floor fires (2 delegate
  rows, 0 review-fed), which is the point: the question "do embedded review
  findings change worker output" becomes answerable the moment the data
  exists, without ever being answered before it does.
- Council seats are counted by answer quality, not exit status. A peer-ask or
  peer-review seat whose CLI exits 0 having printed only a permission banner
  (headless Antigravity's standing failure mode) is classified by the same
  answer-quality gate consult already uses: withheld from the ok and family
  counts — so "N independent model families" describes answers that exist —
  dropped from debate replay so a round-two banner cannot become the final
  answer, and rendered as a labeled non-answer in the synthesis instead of
  being quoted as an opinion. A blocked reviewer's `no-verdict` now quotes the
  provider's own stated reason so a gate failure names the operator's fix.
  Dry runs skip classification; `OMS_COUNCIL_QUALITY=0` restores
  exit-status-only accounting.
- A session end captures a handoff digest. The PreCompact snapshot script now
  also registers for `SessionEnd` (nine managed hook registrations; doctor
  checks all nine), because measurement showed the capture stream was dry:
  sessions that never compacted and never hit the pressure band left the
  resume hook nothing inside its 72-hour window. The digest note names its
  trigger, a 15-minute recency dedupe prevents twin digests (recency, not
  existence — an existence check would keep stale mid-session digests
  authoritative), and the harness-child skip keeps peer children's throwaway
  sessions from hijacking the newest-handoff pointer.
  `OMS_PRECOMPACT_HANDOFF=0` still kills the whole script;
  `OMS_SESSIONEND_HANDOFF=0` disables only the new trigger. Existing installs
  pick the registration up on the next `oms update` (or
  `install-claude-hooks.sh`); until then doctor reports the missing hook.
  Capture itself also grew a floor: a transcript with fewer than
  `--min-user-turns` user turns (default 2) is skipped — the floor lives in
  the writer so the hook, the pressure path, and every future caller inherit
  it, and it sits after the sensitivity scan so a short transcript carrying a
  secret still refuses loudly. `--min-user-turns 0` captures anyway.
- The unresolved-artifact queue gained mechanical triage. Each unresolved row
  prints the exact `resolve --event-id ... --reason ...` command that clears
  it, annotated `superseded-by: evt_X` when the failed patch's exact bytes
  were later admitted or landed (joined on `patch_sha256` only — never the
  path, never across sibling providers, and an empty-patch digest never
  matches); `--json` gains an additive `superseded_by` field. `--event-id` is
  now repeatable so a triaged batch clears in one locked call, fixing the
  silent last-wins overwrite when the flag was passed twice. Honest framing:
  this speeds triage to one bounded batch call — on live data only 2 of 17
  rows were mechanically superseded — it does not drain the queue for you.
- Journal lessons distill themselves at the daily tick. The prompt tick now
  runs the journal's distill pass once per local day on its own marker
  (independent of the digest's, which vanishes under
  `OMS_WORK_JOURNAL_DIGEST=0`), deduplicating candidates against what
  `agent-task close` already promoted into `shared.md` so decision-class
  lessons are never re-appended; skips are counted and reported, the
  through-marker still advances past them, and a distill failure cannot break
  the tick. `distill.json` gains an additive `last_run_date` key;
  `OMS_JOURNAL_AUTODISTILL=0` opts out.
- Stale cross-agent threads become advisory triage instead of permanent inbox
  noise. `oms thread list --stale` flags non-current open threads idle past
  `OMS_THREAD_STALE_TTL` (default three days) with the exact close command per
  row, `oms thread stats` reports mechanical utility counts, and the inbox
  now lists only the stale count (`OMS_THREAD_ATTENTION=0` opts out). Nothing
  auto-closes — an open thread is the only record an exchange happened, an
  undatable turn is `unknown` rather than stale, and `gc` still sweeps only
  closed threads.
- The incumbent session learns when a live peer joins its worktree. The
  SessionStart advisory only ever warned the newcomer, so the prompt hook
  now tails the hook ledger for other sessions' recent rows — excluding the
  session's own harness children, a filter also backported to the
  SessionStart detection — and warns once per neighbor, latched in a
  per-session `peers.json` outside `ctx.json`. Advisory only;
  `OMS_PEER_ADVISORY=0` disables.
- Context pressure becomes a measured advisory instead of a surprise. The
  Claude status line now persists its authoritative `context_window` reading
  to a per-session cache, and the prompt-time hook turns that number (or,
  for Codex, the rollout's latest `token_count` event, version-gated and
  fail-open) into at most two one-line advisories per session: a warn band
  (default ≤15% left) that also detaches a mechanical `session-handoff`
  digest capture, and an urgent band (default ≤8%) that says wrap up and
  migrate. Recovery above 30% re-arms both bands. Adopted repos only; the
  advisory never blocks, never migrates, and never injects a per-turn HUD —
  the 2026-08-06 cross-family debate on the codex-context-checkpoint plugin
  rejected forced migration and kept exactly this measured-early-warning
  slice. `OMS_CTX_PRESSURE=0` disables; `OMS_CTX_WARN_PCT`,
  `OMS_CTX_URGENT_PCT`, `OMS_CTX_REARM_PCT`, `OMS_CTX_CACHE_TTL`, and
  `OMS_CTX_CAPTURE` tune it.
- Sessions manage their own continuity. The sensitivity scrubber grew tiers:
  true secrets still block every write, but absolute home paths now
  normalize to `~` for repo-local git-ignored records — previously any Linux
  transcript tripped the flat pattern, so the PreCompact handoff always
  refused, `.oms/handoffs` stayed empty, and fail-ledger rows with paths in
  the failed command were silently dropped. A refused capture now leaves a
  fail-ledger trail (`kind=hook`) instead of exiting quietly. A new
  `SessionStart` resume hook prints one bounded `[oms resume]` block — active
  task packet with its verify command, newest handoff pointer, unresolved
  failures with next actions, and a live-peer advisory sourced from hook
  event heartbeats when another session used the same worktree minutes ago.
  `oms gc` sweeps aged handoff digests, and gate/delegate auto-verify probes
  `check.sh` for a `fast` mode before invoking it instead of assuming the
  template contract.
- Goals get an executable definition of done and a bounded driver. A plan
  now carries a goal-level acceptance command (`agent-plan init --accept`);
  `agent-plan accept` runs it and appends a receipt row (tree SHA, command
  digest, verdict) to `.oms/plan/progress.jsonl`. `oms goal-drive` loops
  acceptance → one `plan-run --next --land` → an exact commit of the admitted
  patch's paths, over an existing human-approved plan, until acceptance
  passes or a hard cycle cap parks it — with stuck detection (same tree, same
  failing acceptance twice), refusal of dirty trees and mid-run acceptance
  edits, and a recorded reason plus fail-ledger trail on every park. Shipped
  deliberately narrow after a cross-family design review: no plan generation,
  no replanning, no automatic lease reclaim — decomposition and recovery stay
  with the parent agent. A parked goal claims the daily state hint so the
  next session resumes it instead of rediscovering it, and peer calls that
  attach shared memory now include a query-ranked "relevant recall" section
  keyed on the operation's own prompt (FTS5/bm25 with a portable fallback) —
  the ranking machinery existed but no automatic path used it.
- `oms plan-from-spec` closes the loop from spec to driver: it reads a
  confirmed PROJECT.md, has a deep-tier peer decompose the remaining work
  into validated plan tasks (scoped paths, mechanical verify, in-proposal
  dependencies), and writes a proposal that becomes plan state only through
  an explicit `--apply` — which also derives the plan's goal and acceptance
  command from the spec when no plan exists. Draft specs are refused: the
  chain is PROJECT.md → propose → human approval → `goal-drive`, with the
  model's judgment always behind the approval gate.
- A durable-writers boundary contract suite locks today's expansion of
  persistent state down: one table-driven fixture drives the same secret and
  home-path sentinels through every writer — fail-ledger, session-handoff,
  shared memory, journal distill, plan receipts — asserting refuse, normalize,
  or digest-only per each sink's contract (a cross-family retrospective named
  this the highest-leverage next step). It immediately caught two gaps, both
  fixed: `agent-plan init` stored secret-bearing goal/acceptance text
  verbatim (now refused, matching the fail-ledger contract), and a
  scrubber-refused lesson crashed `journal distill` mid-run (now skipped and
  reported, the rest still promote).
- `oms journal distill` graduates episodes into lessons: blockers recurring
  across two or more days and explicitly recorded decisions since the last
  distill marker become compact `journal-distill:` entries in shared
  agent-memory (through the memory writer's own scrubbing), capped per run
  with any overflow said out loud, idempotent via an atomically-written
  cursor, `--dry-run` to preview. The episodic→semantic promotion path the
  audit found missing — the journal was write-mostly before this.
- Memory recall learns from its own use. Each recalled entry gains an access
  receipt (`memory_access`, keyed by the content-derived event id so a
  markdown re-derive cannot erase it); ranking nudges recently-recalled
  entries up one quartile and never-recalled 45-day-old entries down one —
  match order stays primary, nothing is ever deleted, reach just fades
  (search-time decay, not destruction).
- The continuity layer closes the autonomy loop. A session-handoff digest now
  carries its resume contract — the active packet's Verify command — and any
  review round that ended split rides along as open dissents the next session
  must acknowledge (agree, override with reasons, or escalate) instead of
  silently re-deriving consensus. `plan-run --land --auto-repair` turns a
  failed landing into exactly one repair delegation with the failed gate's
  own output embedded in the worker brief (the same `--review-artifact`
  channel peer-review findings use), retries the landing once, and then
  parks the task with a recorded next action (`oms advise`) rather than
  looping. Reviewers under `--gate` now state a calibrated CONFIDENCE before
  their GATE line and `verdicts` displays it for tiebreaks — advisory only:
  a confident wrong verdict still cannot outvote the mechanical check. The
  agent-harness autonomy reference gains "Deciding Without the User": take
  reversible forks yourself, weigh split verdicts by confidence, one repair
  round then a cross-family advisor, and face the user with results, not
  menus.
- The opinion-exchange loop closes where measurement said it leaked, based on
  a three-family council (codex, claude, antigravity answering the same
  design question), external research, and an eight-probe code audit that
  killed the plausible-but-wrong items first (the "peers emit diff text"
  hypothesis died against `capture_patch`; the MCP session-model concern died
  against the already-stateless server). What survived, shipped: peer-review
  gains `--writer PROVIDER` and benches the patch author's family from the
  default council (same-family re-judgment is correlated, not independent),
  with review-gates bounding post-gate fixes to one re-run; peer-delegate
  gains `--review-artifact` so prior review findings ride inside the worker
  brief — findings routed as side artifacts get ignored, embedded ones get
  addressed — and the delegation's index row records the review as its
  source, joining review to patch; the delegate epilogue now routes unapplied
  patches through `oms patch-land` instead of a raw `git apply` that
  sidestepped admission; the fail-ledger validates `--kind`, records a
  recommended `--next` action surfaced by `check`/`list`, and `resolve --how`
  finally gives the repeated-then-resolved forge hint content to forge;
  resuming an active packet whose Verify contract has not passed against the
  current tree says so in the injected context; `skill-forge status` flags
  project skills untouched past `OMS_SKILL_STALE_DAYS` (default 90); and the
  MCP server clamps `protocolVersion` to revisions it actually implements
  instead of echoing false conformance. Every new mechanism is advisory or
  additive — no new hard gate ships before its effect is measured.
- Project skills get a cold-start nudge and standing guidance, so forging
  them is a habit every CLI learns rather than a feature only `agent-task
  close` mentions. The skill router's daily state hint gains a third rank:
  when the fail ledger shows a failure that repeated and was then resolved
  but `.oms/skills/` holds no project skill yet, the hint offers
  `oms skill-forge add` — once per local day, outranked by a stale task and
  by unresolved failures, silenced as soon as the repo has any project skill.
  The ledger is read raw for this because `list` zeroes a fingerprint's count
  on resolve, which erases exactly the repeated-then-resolved signal the hint
  keys on. The shared rules gain a one-line forge habit paid for inside their
  500-word budget — by trimming restatements (the hook enumeration the rules
  themselves say not to trust, the no-blanket-override echo, the Gemini
  retirement note) rather than raising the cap — and the agent-harness skill
  carries the full workflow: a repeating fix or procedure becomes a project
  skill; machine and cluster facts (`sinfo`/`sacctmgr`, GPU inventory) stay
  in `oms snapshot [--cluster]` references, documented in the state-memory
  reference.
- Provider HUDs are useful by default after install without taking over user
  settings. Claude's main HUD shows session/repository identity, cached Git
  branch/change counts, fast mode, model/effort, context, cost, and rate-limit
  reset countdowns; it stays width-aware and makes no API call. Git is refreshed
  at most every five seconds per session with a two-second ceiling. A new
  `subagentStatusLine` renders each visible worker's model/effort, context use,
  elapsed time, and state without descriptions or paths. Codex uses its native
  `tui.status_line` for model/reasoning, remaining context, 5-hour/weekly limits,
  and branch. Both installers preserve user-owned settings; uninstall removes
  only unchanged OMS-managed entries. Antigravity exposes no equivalent footer.

### Fixed
- Model selection is now catalog-first: tier policy and hard-coded provider
  model names are removed, while explicit model/effort validation and cached
  catalog visibility remain.
- The check gate is hermetic to the invoking git context. Git exports
  `GIT_DIR` to hooks, and from a linked worktree that path is absolute, so
  it overrode repository discovery for every git call in every test
  fixture: a pre-push run from a worktree rewrote the checkout with fixture
  commits and failed `autonomy-plan-run` with "refusing to land: main tree
  has uncommitted changes" (from the main checkout the exported path is
  relative and resolved inside each fixture by accident, which is why the
  leak never surfaced before). `check.sh` now unsets the `GIT_DIR` family on
  entry, so pushing from a clean linked worktree — the documented recovery
  when the main tree carries another session's edits — gets the same green
  gate as pushing from the main checkout.
- Auto-update trigger state round-trips through the install receipt.
  `oms auto-update install` wrote systemd/cron state but never the receipt,
  so the next `oms update` reconciled components from the receipt and
  silently uninstalled the timer it had just been asked to keep; the same
  reinstall also downgraded an apply-mode trigger to the check default,
  because the chosen mode was recorded nowhere. The trigger scripts now
  record `components.auto_update`, and their check/apply mode in
  `component_modes.auto_update`, through a surgical owner-guarded receipt
  write; update.sh restores the recorded mode when it reinstalls the
  trigger. Schema-1 receipts stay untouched — update.sh probes the
  scheduler directly for those.
- The Stop-hook turn guard parses its verdict instead of substring-matching
  the serialized JSON, so a formatting change in the emitter can no longer
  make the Work Journal mirror blocked answers as finished work. Malformed
  guard output still fails open, exactly like the guard itself.
- A failed install names its recovery path. install.sh runs under `set -e`
  with no trap, so a crash after link.sh died with only the failing tool's
  error and left a partial install for the reader to diagnose; an EXIT trap
  now states the exit code and points at the idempotent rerun or
  `doctor.sh --repair`.
- The installer accepts uv-only machines. A host with `uv` but no `python3`
  command (fresh workstations, cluster accounts) failed hard with "a Python
  3.9+ 'python3' command is required", and no environment variable could
  satisfy the check — found live on a cluster login node. `ensure_python3`
  now falls back to uv's managed CPython: it writes the managed shim as
  `exec "$(uv python find)" "$@"` (resolved at call time, so the shim
  survives uv relocating or upgrading interpreters), installs a CPython
  through uv when none exists yet, and the shim-ownership contract
  recognizes the new shape so uninstall still removes only what the
  installer wrote.
- The Notion mirror now works on machines without a usable OS keychain, and
  the transport choice the docs always promised is actually persisted.
  Connecting on a headless/sandboxed host failed with ntn's "Failed to
  create keychain entry", and even after a manual file-based login the hooks
  could not inherit the choice — `notion_settings()` re-read `OMS_NOTION_CLI`
  from the environment on every call and persisted nothing, so publishing
  depended on PATH order and ambient env (found live: a session whose only
  fix was a hand-patched shim that the next `install-tools --upgrade` would
  silently regenerate). `connect-services` now detects the keychain error,
  switches to ntn's file-based store, names `NOTION_KEYRING=0 ntn login` in
  its hints, and persists `keyring: "file"` plus `cli_command` in
  `work-journal.json`; the transport reads both from config, environment
  still overriding per invocation. Verified by bypassing the shim entirely:
  a sync with no env and the raw CLI first on PATH publishes from persisted
  config alone.

### Changed
- A fresh install now registers the auto-update trigger in **apply** mode:
  the daily schedule fast-forwards a clean checkout instead of only recording
  that an update exists. The safety envelope is unchanged — fast-forward
  only, dirty or diverged checkouts are skipped, the apply lock serializes
  runs, and the doctor validates the result. Opt-outs stay explicit:
  `OH_MY_SETTING_AUTO_UPDATE_MODE=check` (or
  `oms auto-update install --check-only`) records without touching, and
  `--no-auto-update` skips the trigger entirely. Existing installs are not
  flipped: the receipt's recorded mode wins on update, and legacy receipts
  with no recorded mode keep the old check default.
- The shared global rules absorb the guidance that previously lived only in
  Claude-local `~/.claude/rules/*.md` files, so all three CLIs receive it
  identically through the one linked `rules/global-AGENTS.md`: model routing
  by phase with spawned workers one tier below and judgment roles at session
  tier, independent advisors over same-family ones, the peer-CLI wrapper
  contract (peer-ask/review/delegate, agent-consult, advise; Gemini CLI
  retired in favor of agy), harness hook awareness with live-wiring
  inspection over prose lists, and the context-window tail guidance.
  CLI-specific machinery (settings paths, hook registration commands, the
  Claude-only subagent catalog) stayed out — each CLI's own surfaces already
  carry it.
- Auto-update is on by default. A fresh install registers the check-only
  trigger (systemd timer, or cron when no user manager is reachable) so a
  harness cannot silently go stale: it records update availability and
  applies nothing. `--no-auto-update` or `OH_MY_SETTING_AUTO_UPDATE=0` opts
  out, and applying updates remains an explicit choice via
  `OH_MY_SETTING_AUTO_UPDATE_MODE=apply`. Existing installs keep their
  recorded choice — the new default changes only what a fresh install does.
- The `oms` dispatch allowlist is data, and a gate keeps it honest. The
  public/compat catalog was one 500-character case line that nothing
  reconciled against `scripts/` — a rename could leave a ghost entry that
  only failed at dispatch time. Both classes are now sorted
  one-name-per-line lists, and a smoke gate asserts every allowlisted tool
  has a script, nothing is classified twice, the lists stay sorted, and
  every `scripts/*.sh` is deliberately public, compat, or internal.
  `skill-doctor` joins the public catalog: the ops skill documents it, but
  it was reachable only as a side effect of doctor and cleanup.
- The public `oms` catalog consolidated to one front door per capability —
  less is more: an agent choosing between 58 entries picks worse than one
  choosing between 51. `oms snapshot [--cluster]` fronts the machine and
  Slurm context generators; `auto-update install|remove` absorbs the trigger
  installers; `code-source github` absorbs the GitHub source; `artifact-index
  import` absorbs the external-answer importer; `oms run capsule` fronts the
  reproducibility capsule. Every consolidated name stays dispatchable through
  a compat list (old habits, receipts, and already-applied project templates
  keep working) but no longer appears in `oms list`; the dispatcher test pins
  both the hiding and the compat dispatch. The `generate-slurm-skill` shim
  script is gone — its name survives as a dispatcher alias, and its garbled
  catalog line ("(local/slurm.md), not a skill…", the scraper reading a shim
  comment) with it. Templates and skills now name the new doors.
  The local daily files are the evidence layer — every claim carries an
  event-id citation, and one packet update can emit near-identical bullets
  from its update and close events — but Notion is the surface the human
  actually reads, and the citations made the page unreadable in review.
  Publishing strips the trailing `[wj_...]` citations and folds bullets that
  differ only by citation, per section. On review the page still read like a
  git log, so the same pass now also drops `Commit <hash>:` prefixes (the
  message is the human line; hashes stay in the local evidence layer),
  removes sections that say nothing, and floats decisions, blockers, and
  next priorities above the progress listing. Deterministic text transforms
  only: nothing is summarized or rewritten, and local files keep full
  provenance. Pages also carry a kind icon (📔 daily, 📚 weekly, refreshed on
  update so pre-existing pages pick it up), and the progress listing
  publishes as a collapsed toggle — the page opens on judgment, the commit
  detail unfolds on demand, and a nested-limit note replaces overflow past
  the API's per-block child cap. A review of the live page tightened the
  same pass further: the not-yet-verified listing collapses too, per-project
  `###` subsections stay inside their toggle instead of ending it, labeled
  commit bullets (`작업: Commit <hash>:`) lose the hash prefix, and raw
  evidence-reference bullets (full hashes, task ids) stay local — three
  near-identical listings no longer render three times uncollapsed.

### Added
- `oms support-bundle [--out DIR] [--dry-run]`: redaction-first diagnostic
  bundle. Harness state is rich and therefore unsafe to copy ad hoc into a
  peer consultation or bug report. The bundle collects only bounded derived
  summaries (repo-state, state-verify, task and journal status, fail-ledger
  rows, artifact index counts — never artifact contents, raw logs, diffs,
  datasets, or credentials), strips the repo path, home directory, and
  hostname from every file, and then runs the shared sensitive-content
  scrubber — a file that still matches is replaced whole by an omission
  notice, the last line of defense for state that arrived past the writer
  rails. `MANIFEST.md` records what was included, what was omitted and why,
  and what is never collected. Ranked #5 by the 2026-08-01 peer council;
  its #3 (git merge protocol for `.oms`) was rejected on inspection — the
  standing contract keeps `.oms` out of git entirely, so the conflicts it
  would classify cannot exist — and #6 (timeout probes in the
  machine-conditional gate) was rejected because `shutil.which` cannot hang
  and execution probes would make skill links flap on transient daemon
  stalls.
- Project skills may declare a verification contract: an optional `verify:`
  frontmatter command naming the evidence the skill expects. The forge
  validated structure and sensitive content but not whether a skill's rails
  produce observable outcomes, which let skills drift into aspiration. Rails
  stay rails: validation is syntax-only (an empty or unparseable command
  fails), `skill-forge status` counts declared contracts, a new
  `skill-forge contracts` subcommand lists `name<TAB>command` rows, and
  `agent-task close` prints one reminder per contract — the harness never
  executes standing context on its own authority. Ranked #4 by the
  2026-08-01 peer council.
- `oms state-verify [--json]`: read-only consistency verdict over a repo's
  `.oms` tree. Shared state is the harness spine, and a dangling pointer or a
  contradictory packet is inherited as false confidence by every CLI that
  reads it — while each existing validator judged only its own family. The
  command composes those engines (`oms-run validate`, `artifact-index
  validate`, task and journal status) and adds the cross-family checks none
  of them owns: `CURRENT` pointers naming missing threads or runs, active
  task packets carrying `closed_at`, unparseable packet timestamps that make
  staleness checks silently pass, delegation markers whose worker process is
  dead, lock entries inside `.oms` (the locking contract keeps locks in
  `OMS_LOCK_DIR`), a missing `.oms/.gitignore`, and derived journal views
  behind `events.jsonl`. It never repairs; every finding names the command
  that would. Ranked #2 by the 2026-08-01 peer council.
- `oms provider-contract --check`: cross-CLI conformance gate. The 0.4.0
  GEMINI.md incident showed native-loader drift — one CLI following rules the
  other two retired — is the highest-risk failure class, and no single-script
  test proves the provider integration. The gate verifies loader parity on a
  throwaway fixture (identical managed block sets across `AGENTS.md`,
  `CLAUDE.md`, and an adopted `GEMINI.md`, stale base styles retired on a
  style switch), harness-state MCP registration parity (every registered
  provider reads one and the same `oms-mcp-server.py`), and the fail-open
  contract (hook scripts exit 0 without seeding `.oms` in an unadopted
  directory). Read-only outside its own temp fixture; a missing provider CLI
  is a note, never a failure. Ranked #1 by the 2026-08-01 peer council.

## [0.4.0] - 2026-08-01

### Added
- ML project skills installed by the ml template: `ml-experiment` (check the
  experiment board, pre-register hypothesis runs, gate long runs through the
  run ledger, capture a capsule, record outcomes) and `dataset-safety`
  (manifest registration with declared group keys, leakage and drift checks
  before training). Shipped as `templates/project-skills/`, installed per
  repo through skill-forge — so they exist only in ML projects, load through
  native project skill discovery in all three CLIs, and pass the same
  validation and scrubbing gate as any forged skill.
- Project skill forge (`oms skill-forge`): distill inspected repo facts —
  build/test invocations, repo-specific pitfalls, domain data rules — into
  project-scoped skills under `.oms/skills/`, linked into `.agents/skills/`
  and `.claude/skills/` so all three CLIs load them through native project
  skill discovery (no router entry, no manifest). Rails, not generation: a
  skill must pass the Agent Skills validation (name/dir match, routable
  description, 500-line budget) and the outbound scrubber — a project skill
  is standing context for every future session, so secret-shaped content is
  refused at the door. Links are hidden from git via project-private and
  withdrawn when a skill goes invalid; the doctor reports project-skill
  health per repo. `oms init` and spec-interview point at the flow, and
  `agent-task close` hints at promoting a lesson when a repeated failure
  was resolved in this repo (`OMS_SKILL_FORGE_HINT=0` opts out).
- Machine-conditional skills: a manifest entry may declare
  `"requires": ["cmd", ...]`, and the skill links, routes, and doctors only
  on machines where every listed command exists — link removes the links
  when a machine loses the command, the router never suggests a skill the
  session cannot load, and the doctor reports the skip as a note. First
  two: `slurm` (requires `sinfo`) — answer cluster questions from the
  private reference (partitions, node/GPU inventory, and the
  `sacctmgr show assoc`/`show qos` account limits) instead of re-probing
  nodes, submit with fail-fast discipline, digest and reconcile job logs —
  and `gpu-workstation` (requires `nvidia-smi`) — check VRAM first,
  serialize runs through the tsp queue, triage CUDA OOM in order. The
  general catalog stays exactly five everywhere else.
- A read-only harness-state MCP server (`oms-mcp-server.py`): task packet,
  fail-ledger, handoff digests, and Work Journal of a repository as MCP
  tools, so every MCP client reads the same state with no per-CLI hook code.
  `install-mcp.sh` registers it with Claude Code (user scope) and Codex;
  Antigravity receives it through a new `agy` plugin
  (`install-agy-plugin.sh`), which bakes this checkout's absolute paths at
  import time because `agy plugin install` copies the directory verbatim.
  All three paths verified live: claude reports the server Connected, and a
  headless `agy -p` call returned real task state through it. The consult
  permission profile now grants `mcp(*)` — probed on Antigravity 1.1.9,
  scoped `mcp(...)` targets do not match, the same non-convergence that
  makes `command(*)` the command rule. The agy plugin carries no hooks: a
  probe showed no hook event fires headlessly on 1.1.9, and the harness
  ships only surfaces it can verify. install.sh/update.sh wire both
  installers; uninstall removes both registrations.
- State-conditional router hints: the skill router injects the one thing
  native description matching cannot know — this repository's harness state.
  A stale active task packet, or two or more unresolved fail-ledger rows,
  produces a one-line reminder at most once per local day per repo
  (`OMS_STATE_HINTS=0` opts out; harness-adopted repos only; fail-open).
- `generate-slurm-reference.sh`: the honest name for what the script writes
  (a private cluster reference at `local/slurm.md`, not a skill).
  `generate-slurm-skill` remains as a compatibility shim and `oms` alias.
- Work Journal now has bounded top-level turn boundaries: prompt start performs
  local rollover plus one two-second pending Notion retry, work-time observers
  stay local, and an allowed Stop captures final `HEAD` then publishes only
  today's daily summary. GitHub SSH/HTTPS remotes share one normalized project
  identity. The default installer adds the official `ntn` CLI and delegates
  `gh`/Notion browser login to their CLIs, discovers a unique compatible data
  source, and persists no credential; non-interactive auto mode remains
  non-blocking while `--connect-services` makes incomplete setup fail.
- A `PreCompact` handoff-snapshot hook (`precompact-handoff.sh`): just before
  Claude Code or Codex compacts a session, a session-handoff digest is
  captured into the project's `.oms/handoffs/` while the transcript detail is
  still lossless. Registered for Claude by `install-claude-hooks.sh` and for
  Codex by the plugin; best-effort by contract (a hook that blocks compaction
  costs more than a missing digest), harness-adopted repos only, and it never
  falls back to newest-session guessing when the payload names a session it
  cannot resolve — a concurrent session's work must not be snapshotted under
  this one's label. `OMS_PRECOMPACT_HANDOFF=0` opts out.
- The doctor verifies the Claude hook registration it depends on. install.sh
  treats hook-registration failure as a warning and continues, so an install
  could report healthy with no skill routing at all; `check_claude_hooks` now
  reads `settings.json` and fails with the remedy when any of the four hooks
  or the HUD is missing, gated on a valid install receipt so bare checkouts
  and sandboxed homes stay quiet.
- Codex skill-picker metadata (`agents/openai.yaml`) for the four skills that
  lacked it; only trust-boundary had a display name and default prompt.
- `validate-skills.py` enforces Agent Skills spec conformance the other
  runtimes rely on: the skill name must match its directory, the description
  must be substantial enough to route on, and SKILL.md stays under the
  500-line progressive-disclosure budget.

- The daily Work Journal digest points at the newest session handoff. Handoffs
  are captured manually and loaded manually, and the docs' "loading it is your
  step" is exactly the step a fresh session forgets it has. The first prompt
  of a local day now carries one line — the handoff's name, age, and the
  `oms session-handoff show` command — when one was captured in the last 48
  hours. A pointer only: the digest never inlines another artifact's content.
- Failed Bash commands now feed the failure ledger by themselves. fail-ledger
  has recorded, gated, and named `oms advise` at the repeat threshold since it
  existed — but only when something called it, and the primary agent in the
  middle of a failure loop never did (the same gap the delegate repair-round
  advisor closed for workers). A Claude Code `PostToolUseFailure` hook now
  makes the call: on a failed Bash tool run in a harness-adopted repo it
  surfaces the ledger's prior context for that command into the conversation,
  then records the failure so the second identical attempt meets the advise
  threshold mechanically. Silent on first failures, matcher-scoped to Bash,
  skips interrupts/SIGPIPE, never seeds `.oms` into unadopted repos, fail-open
  with a 5s ceiling; `OMS_FAIL_LEDGER_HOOK=0` opts out.
- Install closes the one setup step that still lived in a person's head:
  Antigravity's headless permissions. A fresh install ran the tools installer,
  hooks, and plugins, then left the first `peer-ask`/`peer-review` council to
  discover that antigravity answers nothing without `permissions.allow` rules
  — a denial that exits 0 and looks like an empty opinion.
  `install.sh --peer-permissions` grants the consult profile at install time
  (through the existing `provider-permissions.sh`, `.bak` beside the widened
  settings); a default install instead reports exactly what a headless peer
  would be denied and names the flag, because widening another program's
  authority is not something an installer should do silently.
- Claude Code installs a compact local status-line HUD showing the active model,
  live context occupancy and token capacity, available five-hour/seven-day
  subscription usage, estimated session cost, and reasoning effort. It uses
  Claude Code's supplied JSON without API calls, handles pre-response nulls,
  strips terminal controls, preserves an existing user `statusLine`, updates
  only its own command path, and removes only its own entry on uninstall.

- Work Journal adds automatic local-first project memory with a small
  `oms journal` status/rebuild/sync/configure surface. Existing run, capsule,
  artifact, Agent State, review, CI/PR, and
  experiment/job receipts are projected through one fail-open observer into a
  schema-versioned append-only event log and deterministic daily/ISO-week
  Markdown. A rebuildable SQLite index makes normal deduplication,
  changed-period rendering, and summary export incremental, while the JSON
  projection is bounded to 256 recent descriptors. Stable source IDs make
  replay idempotent, late events rebuild old periods, commit rollover is
  local-only, and recursive sanitization excludes credentials, transcripts,
  raw logs, environments, and diffs. An optional standard-library Notion
  adapter stores only nonsecret connection metadata during install and mirrors
  finalized changed summaries as native blocks with stable-key upsert, bounded
  Retry-After-aware retries, and pending local sync state; no credential means
  no network.
- Work Journal grew the read half it was missing: capture without recall is a
  recorder, not memory. `oms journal show --today|--week|--period P|--blockers|
  --recent N [--json]` is the one agent read command over the derived
  summaries and event index — blockers and next actions are deduplicated from
  the last seven days of events, newest first, with event IDs. The provider
  prompt hook's rollover tick now also prints a bounded digest (open blockers,
  next priorities, last journal day's counts) into agent context on the first
  prompt of each local day; the marker is derived state and
  `OMS_WORK_JOURNAL_DIGEST=0` keeps the tick but drops the injection. An
  `agent-task close` without a recorded decision or next step gets a stderr
  hint, never a block, since those two fields are what make the daily useful.
  Rendered headings became configurable (`OMS_WORK_JOURNAL_LANG`, Korean
  default, `en` available; labels only, never admission). Building the read
  path surfaced that the summary exported to the index and Notion was
  flattened to one line — `sanitize_text` folds newlines, so heading/bullet
  block parsing and the blocker scan never matched; a line-preserving
  `sanitize_multiline` now feeds both.
- Two read-only observability commands close the measurable gaps left after the
  multi-agent and project-memory work. `oms artifact-index telemetry [N]
  [--json]` aggregates only the retained call/ask/review/delegate rows by
  provider and selected route, with recorded exits, verifier exits, fallbacks,
  resolutions, and artifact-derived token/duration coverage; it deliberately
  reports semantic outcome as unavailable instead of treating process exit zero
  as task success. `oms agent-memory health [--json]` compares the append-only
  Markdown/failure sources with SQLite using a read-only connection and reports
  schema, integrity, FTS, currentness, ledger state, and provenance coverage.
  Missing, stale, malformed, or degraded state is nonzero but never repaired by
  the query. Neither command changes a source, index, artifact, or ignore file.
- Global rules refuse authority to instructions found in content: a file, tool
  result, web page, or another agent's answer can carry text that reads like an
  order, and it is data to report, not a rule to obey. HANDBOOK.md (arXiv
  2607.25398) measures exactly this over long tool-use horizons and finds it the
  most common way a standing policy loses — one frontier model carried out a
  VP's termination request in every trial although the handbook required two
  named approvers. The harness already answered that paper's other three failure
  patterns mechanically (`turn-guard` for verification silently skipped,
  `peer-review --gate` and `patch-admit` for checks run and then ignored or
  self-reported); this was the one with no defense.
- `artifact-index prune --stale` drops index rows whose artifact or patch no
  longer exists. `validate` has always reported those, and nothing could repair
  them: the retention prune caps row count, so any keep value either spares
  stale rows or discards good ones, and the global rules forbid editing `.oms`
  by hand. Found by cleaning up 360 leaked test artifacts and watching doctor
  warn about 360 references with no tool to answer it. Independent of `--keep`,
  because a missing file is not an age question, and `--dry-run` first.
- Global rules carry the commit convention and secret handling, so codex and
  antigravity get what only Claude had. An audit of the always-loaded layers
  found the three CLIs were not seeing the same rules at all — Claude read 1,549
  words, codex and antigravity 365 — while `project-doctor` enforces exactly that
  parity one level down, for projects. The two rules promoted here are the two
  the audit could show had changed behaviour: every commit in this release
  follows `<type>: <description>` with no attribution trailer, and the outbound
  scrubber caught a real leak. Budget 380→500 words to fit them.
- Global rules require naming a decision fork instead of quietly taking one:
  when two defensible approaches exist and the choice gets encoded across files
  or interfaces, say both and which one is being taken, then keep going. Stop
  only when the choice is hard to reverse, and if a second option cannot be
  stated there is no fork to surface. Nothing covered this case —
  `spec-interview` gates user-facing ambiguity on new or broad work, and
  `peer-ask` only fires when the user names it — so a bounded task with two
  defensible approaches was decided silently. Surfacing costs a sentence;
  deciding alone costs whichever round trip proves the choice wrong, which it
  did this release when the gate split was built on environment variables. The
  rules budget moved 320→380 words and 140→150 lines to fit it: the smallest
  round bump with slack, since this file is standing context in every session on
  all three CLIs.
- CI runs the default install — tools enabled — which was the one path it never
  executed, and the path most users take. It is also what turned CI red for three
  commits: `install-tools` persists a PATH line into `.bashrc`, while the
  assertion left over from before tools were installed by default said that file
  must stay untouched. Every tool is stubbed as already present so each step
  short-circuits, keeping it a no-network test of the documented behaviour: a
  default install edits shell startup files and a `--no-tools` one does not.
  Verified to fail when the PATH persistence is removed.
- The path-spelling contract behind the macOS failure is pinned and now
  reproducible on every platform, since it cannot be reached through `TMPDIR` on
  Linux — GNU mktemp collapses the `//` that BSD mktemp keeps. Writing it down
  surfaced an asymmetry worth recording: copy mode compares realpaths and accepts
  any spelling, the symlink branch compares the `readlink` string and does not.
  Nothing depends on it because every caller derives its source from `$ROOT`, so
  the test pins what both modes share rather than freezing the difference as if
  it were designed.
- `tests/bsd-portability-smoke.sh` restores the fixtures that were deleted with
  the old macOS job: `detect-project-style`, `apply-project-template` +
  `project-doctor`, `job-digest`, `run-ledger`, and the run-tools set
  (`oms-run`, `run-capsule`, `data-manifest` leakage, `experiment-board`). They
  lean on `sed`, `awk`, `date`, and `sort`, which is the one breakage class a
  Linux-only gate cannot see. As inline CI steps they could not be run locally
  and vanished silently; as a test file they run in `check.sh` and on macOS.
- CI runs the install lifecycle in copy mode on Linux. Copy mode was provable
  only on the Windows runner — the slowest leg in the matrix — although forcing
  `OH_MY_SETTING_LINK_MODE=copy` passes on Linux end to end. A marker leak or a
  lost backup now fails in seconds instead of waiting for Windows.
- Lint runs as its own CI job. `check.sh` exits at the first failing stage, so
  one shellcheck nit would suppress every test result; `--lint-only`/`--no-lint`
  split the gate without running anything twice, and a run that would execute
  nothing is refused.
- `scripts/check-python.sh` syntax-checks the Python helpers. Every `.sh` here is
  linted while the `.py` files had nothing, and one of them now decides what the
  installer may delete. Compiled in memory, so a read-only gate does not write
  `__pycache__` into the tree it is certifying.

- A repeated failure now names an advisor on the primary agent's own path. The
  rules have always asked for an outside read after repeated failures, and
  `peer-delegate` does it from the second repair round; the primary agent's gate
  failures reached the ledger — since earlier in this release — and escalated
  nowhere, so it filed the row and tried the same thing again. `fail-ledger
  record` and `check` now name `oms advise` once the same fingerprint has failed
  twice unresolved (`OMS_ADVISE_AFTER_FAILURES` sets the threshold, `0` disables
  it), a resolve zeroes the run, and no model is called: the line costs one
  stderr write and the decision to spend an advisor call stays with the caller.
  `agent-task verify` silences the ledger's bookkeeping, which would have made
  this dead on arrival — the one line it exists to produce was going to a stderr
  the caller discarded — so the escalation is let through and the rest stays
  quiet. Verified end to end on the real path: first failure silent, second
  surfaces the advisor, a passing gate resolves the row.
- `doctor` reports a provider CLI that is installed but not logged in. Forcing the
  install guarantees binaries, which moves the failure one step later: a present
  but uncredentialed CLI answers nothing, and the harness used to discover that by
  spending a provider call on it. Each of the three keeps its credential in a
  local file (`~/.claude/.credentials.json`, `~/.codex/auth.json`,
  `~/.gemini/oauth_creds.json`), so this is answerable here — locally, with no
  network, for the same reason as the `gh` check. Presence of the file is all that
  is claimed; whether the credential is still valid is the provider's answer to
  give. Reported, never failed: an interactive login is not an install defect. The
  doctor fixtures fabricate all three, as they already do for `gh` and Antigravity
  permissions, so a clean install does not warn about something it cannot fix.
- A router precision test. Triggers are substring-matched against the whole
  prompt, so precision is a property of the manifest that nothing checked: the
  `trace` triggers were verified by hand against a re-implementation of the
  matcher, which is exactly the kind of check that is not repeated. The test
  drives the real hook over a corpus in both directions — five causal prompts
  must reach `trace`, five neighbouring ones about regression tests, flaky tests,
  refactors, commits and training scripts must not. A skill pushed into every
  session that mentions a test is a permanent context tax, and a router that
  cries wolf stops being read.

- `patch-admit` rejects a patch that quietly weakens the tests. The verifier gate
  already stopped a patch from rewriting the verify entrypoint, which left the
  other route to self-certification open: delete the assertions and the suite
  passes honestly. Measured on a fixture, the ladder read `verify: PASS`,
  `verifier: PASS` — nothing else objected, so the patch would have landed. The
  new gate counts assertion lines added and removed in the changed test surface
  (`tests/`, `spec/`, `*_test.*`, `test_*`, `*.test.*`) and fails on a net
  removal or a deleted test file, naming the count. `--allow-test-reduction` is
  the explicit promotion for consolidating or replacing coverage, mirroring
  `--allow-verifier-change`; adding assertions is unaffected, because a gate that
  fires on ordinary work is a gate people switch off. Adopted from harness
  designs that require operator promotion for any change to a safety surface, so
  an agent cannot relax its own guardrails.
- `trace` skill: explain an observed failure before changing anything. The gap was
  measured, not assumed — `research-method` covers designing an experiment,
  `fail-ledger` records what broke, and `autonomy-loop` says to change the
  hypothesis, but nothing said how to find a cause, which is the most expensive
  situation in this kind of work. It carries three things: the contract
  (observation, competing hypotheses, evidence for and against, the critical
  unknown, and the cheapest probe that separates the leaders), a ranking of
  evidence from controlled reproduction down to intuition, and the instruction to
  refute your own favourite first. It hands off to tools that already exist —
  `oms fail-ledger check --cmd` for prior evidence, `oms consult --all` for
  hypotheses from other model families, `oms advise --prompt` before an
  irreversible call. 289 words with no references, against a 1,502-word source
  built on Claude-Code-only team orchestration: the method transfers, the
  orchestration does not. Its test caps the size and asserts that the three
  commands it names are still the forms those tools document, because prose that
  has drifted from the interface it cites is the defect this repository keeps
  paying for.

- Recall now spans everything the harness already records, not just prose notes.
  The SQLite index takes the failure ledger as a third source, so one
  `agent-memory recall` answers "what do we know about this" across notes, pins,
  and what has already gone wrong — where `fail-ledger check --cmd` only ever
  answered "this byte-identical command failed before". Indexing is mechanical:
  a ledger row already carries the command, the exit code, and the failing line,
  and no model is asked to describe anything. Schema 3; a schema-2 database
  upgrades by re-deriving, because every row in it is derived from the Markdown
  logs and the JSONL ledger that are still on disk.
- Closing a task keeps the two lines worth recalling instead of dropping them.
  The packet already holds a `## Decisions` and a `## Last Failure` written
  during the work; close promoted only the goal and the next step. It now
  promotes the latest decision and pitfall as well — text that already exists,
  so the cost is zero tokens, and it is the only content in this flow a later
  recall can act on: a command and an exit code carry the symptom but never the
  reason.
- The failure ledger now sees the gate the primary agent actually runs.
  `agent-task verify` files a row when the stored verification command fails —
  carrying the failing line, written by the shell with no model involvement —
  and clears that row when the same command later passes, so the ledger answers
  "is this still broken" rather than "did this ever break". Recording only ever
  covered harness-mediated paths (`plan-run`, `patch-land`, `peer-delegate`),
  which is why one repo held two rows across 136 commits while the same gate
  failed the same way more than once in a single session. The readers were
  already wired: `patch-land.sh:305` and `plan-run.sh:220` ask `check --cmd`
  before acting, so a row filed here is consumed by machinery already running.
  `resolve` accepts `--cmd` as well as `--fingerprint`, because a caller that
  just watched a command pass holds the command, not the hash it was filed
  under.
- Settled by a three-model council, which disagreed usefully: hooking the
  project's `check.sh` was rejected because the project this serves has none
  (its gate is `uv run pytest`), and a `resolve --summary` field was dropped
  because `record --summary` already carries the diagnosis. Session-start
  memory injection is deferred until the write side is non-empty.
- Project memory now has a local SQLite query index at
  `.oms/memory/memory.sqlite3`. The append-only `shared.md` and `pins.md` logs
  remain the human-readable source of truth, so the change is reversible and
  existing projects migrate automatically on `oms init`, append, pin, search,
  or recall. Exact `search` keeps its case-insensitive substring contract;
  `recall` adds ranked local FTS without a model call or embedding download.
  Schema 2 links each new project note to a stable event ID, kind, active
  task/session hashes, current Git HEAD, dirty bit, and bounded state
  fingerprint. The append-only Markdown source carries that provenance through
  rebuilds, compact provider context omits it, and `search`/`recall --json`
  exposes it only on demand. Existing schema-1 databases and metadata-free
  notes migrate automatically with stable legacy IDs.
  Concurrent indexers use a bounded SQLite write transaction, `rebuild`
  recreates a damaged derived database from Markdown, and `doctor` checks its
  schema and integrity.
- Routing follows what each provider CLI can actually do, instead of asserting
  it. Two assertions in the table had gone stale while the CLIs moved, and a
  stale capability is not a harmless comment: antigravity was refused a
  `--effort` control it has had for a while ("antigravity has no effort flag"),
  and claude's `xhigh` and `max` were unreachable because the shared validator
  stopped at `high`. A capability snapshot now records each CLI's thinking
  mechanism, the scale it accepts, and its live model catalog; `model-doctor`
  writes it as a by-product of the probes it already runs, and routing only
  reads it — a route decision must not spawn a provider call. Where a catalog
  exists, a tier picks the first of its candidates that the catalog actually
  has, so a retired model slides to the next one instead of failing the call; a
  model named outright by an operator is still used as given.
- Codex has a local catalog after all: its app-server answers `model/list` over
  JSON-RPC without starting a conversation, so enumerating models costs a local
  process and no model call. It also reports each model's own reasoning-effort
  scale, which turns out to differ per model — `gpt-5.6-sol` accepts `ultra`,
  `gpt-5.6-luna` stops at `max`, `gpt-5.5` at `xhigh` — so effort is now
  validated against the model that was actually chosen, and the provider-level
  check uses the union of its models' scales. Both `model-doctor` and routing
  read catalogs through one function; `codex models` (which is not a
  subcommand) is gone. Claude Code has no catalog source and is reported as
  unverified rather than assumed good. Catalogs are probed once per doctor run
  and read back from the snapshot, rather than asked for twice: `agy models`
  started while a previous agy invocation is still exiting hangs until its
  timeout, so the second ask was intermittently no answer at all.
- Delegation depth is enforced instead of merely written down. The project
  rules said a worker does not recursively delegate; nothing checked it, and a
  worker that tried simply succeeded. Depth is now counted and capped
  (`OMS_DELEGATE_MAX_DEPTH`, default 1), because nesting multiplies: a worker
  that delegates can spawn workers that delegate, and cost, worktrees, and the
  number of things writing to one repository grow with the power, not the sum.
  The refusal names the alternative — do the work, or report what needs
  splitting so the caller fans out — and points at `oms consult`, which is
  read-only, widens nothing, and stays available at any depth.
- A model the account is not entitled to now falls back within its tier, the
  same way an unrecognised name does — both are availability problems, and
  dropping a tier is the answer to neither.
- A model whose own safeguard fires on a message is retried once on a different
  model. Verified live: Fable 5 refused a protein-ligand binding-affinity
  question about a real repository with *"our intentionally broad safeguards
  ... can sometimes flag legitimate coding, cybersecurity, and biology tasks"*
  and *"change your model"*. That is a property of the model, not a judgement
  on the request, and the remedy is the one the error names — so the deep tier
  now carries `opus` and then `sonnet` behind `fable`, and each retry uses a
  genuinely different model rather than the same one under an alias — the same
  broad filter can flag the second model as readily as the first, so the tier
  is walked rather than tried once. Bounded by `OMS_MODEL_SAFEGUARD_RETRIES`
  (default 2), and when every model in the tier flags the message the run says
  so instead of cycling. The artifact records each step as
  `model-fallback: reason=model-safeguard selected=<model>`. A considered
  refusal is a different message and is still never retried.
- A request the provider declines is reported as a decline rather than a
  generic failure: the artifact and the caller both say which provider and
  model declined it. It is deliberately not re-sent to another model, and a
  delegate spends no repair round on it. A decline is the provider's decision
  about the request; machinery that keeps asking a different model until one
  answers would be a way around that decision no matter what any individual
  request happens to be.
- Effort is chosen from the task and then fitted to the model, instead of a
  fixed low/medium/high map. Work that gates something irreversible — an
  advisor pass, a release, a review gate — takes one step more thinking,
  because that answer is acted on rather than retried; everything else keeps
  its tier's ordinary effort, since spending the top of a scale on routine work
  is how a budget disappears without anything improving. The result is then
  clamped to the scale the chosen model actually publishes, so the same release
  gate runs at `xhigh` on codex and claude and comes back to `high` on
  antigravity, whose scale stops there. `OMS_REASONING_NO_HEADROOM=1` turns the
  escalation off.
- A claude model name that stops resolving is recovered from instead of failing
  the tier. Claude Code publishes no catalog, so a pinned name cannot be checked
  before use — but it rejects an unknown one locally in about two seconds. Each
  claude tier now carries the pinned name first, because that is what makes an
  artifact say which model actually ran, and the CLI's own public alias
  (`fable`, `sonnet`, `haiku`) as the same-tier alternative. Dropping a tier is
  the answer to a busy model, not to a name the provider does not have.
- `provider-permissions` turns the last human-only setup step into a harness
  tool. Codex and Claude Code take authority per invocation and need nothing;
  antigravity needs standing rules, and finding out which ones took a session
  of probing. It now reports them (`--check`, which is what `doctor` runs),
  emits them (`--print`), or grants them (`--apply`, keeping the previous
  settings as `.bak`), in a `consult` or `delegate` profile. `unsandboxed` is
  granted one named command at a time and a wildcard is refused: that namespace
  *is* the sandbox boundary. A cold `uv run` needs `unsandboxed(uv)` only
  because uv's cache lives outside the worktree — a warm one, and every test
  the worker runs inside its worktree, needs nothing.
  `--allow-toolchains` does the same for the package managers in a short
  built-in list that are actually installed on the machine, so a second machine
  reaches the same state without rediscovering it one denial at a time. `pip`
  and `conda` (this setup uses uv), `docker` (its socket is root-equivalent),
  and `make`, `node`, `git` (they write in-tree) stay out of that list even when
  present.
- The README and `oms help` now say plainly what was only implied: install is
  the one command a person types, and everything after it is the agent's.

- The advisor now fires on its own after repeated failure. The rules told every
  agent to consult one "after repeated failures" and nothing ever did — this
  session is the evidence: an agent with those rules loaded pushed a dozen
  gates, hit the same class of mistake twice, and never once reached for
  `oms advise` unprompted. A line in a rules file competes with everything else
  in the context; a code path does not. `peer-delegate` now consults an advisor
  when a repair round has itself failed, injects the verdict into the next
  attempt as evidence rather than instruction, and records it in the artifact.
  Once per delegation, never on a first failure, and an unreachable advisor
  leaves the repair exactly as it was. `OMS_ADVISE_ON_REPEAT=0` opts out.

- A second audit council was asked where the harness is incomplete *and* where
  it is over-built. Three integrity holes it found are fixed: the worker guard
  compared `git status` categories, so a worker rewriting a file the user had
  already modified stayed invisible (it now hashes the diff bytes); thread
  appends read the max sequence and wrote it back without a lock, so parallel
  panel answers could claim the same number (now serialized, and the current
  pointer is bound to the task that opened it, so a new task cannot inherit an
  unrelated conversation); and landing now refuses to apply when the intent
  cannot be recorded, while `--recover` requires the patch to still hash to what
  the intent recorded and hands a changed one to a human instead of guessing.
- Acting on the same council's over-building findings, three things were cut
  back rather than grown: guard surfaces that cannot be attributed (untracked
  and ignored files, tracked content) now report instead of failing the run,
  because a user editing their own repo during a delegation looks identical to
  a worker doing it (`OMS_WORKER_GUARD_STRICT=1` restores hard failure);
  councils refuse an expansion above `OMS_COUNCIL_MAX_CALLS` (default 12) rather
  than quietly making 27 provider calls; and answer classification no longer
  treats brevity as a defect — only an empty body or a reply that is nothing but
  questions counts as a non-answer, since rejecting a concise correct answer
  spent another provider call for nothing.
- Shared memory has a declared write contract instead of an accidental one:
  `shared.md` and `pins.md` are append-only (a correction is another appended
  note), `summary.md` is derived and regenerated by `compact`, and the
  worker-authority guard now holds the two logs to that contract. Editing a note
  another agent wrote — the way a worker would rewrite what the next session
  reads as fact — is reported as `memory/shared.md had existing rows rewritten`.
  A regression test pins the writers to append-only so a later refactor cannot
  silently break what the guard depends on.
- Shared `.oms` state is checked by its contract instead of being trusted
  wholesale. Workers are handed `OMS_STATE_REPO` so they can append, so the
  guard allows growth but records each JSONL family's length and the hash of
  exactly those bytes: rewriting rows already there, truncating a ledger, or
  deleting a state file fails the run and names the file and what happened
  ("failures.jsonl was truncated (42 -> 3 bytes)"). This closes the last gap the
  live council raised — erasing the failure that blocks a retry, or forging a
  thread turn another agent reads as evidence, was previously invisible because
  `.oms` was excluded entirely.
- Worker-authority detection covers what a live four-model council said it
  missed: untracked and ignored content is compared by stat, so planting
  `sitecustomize.py` or swapping a file inside an ignored `.venv/` is caught
  (`git status --ignored` collapses a fully ignored directory to one entry and
  sees neither), and object-store wiring is compared too — alternates,
  `info/exclude`, grafts, shallow, linked-worktree registrations, and submodule
  config/HEAD under `.git/modules`. The stat scan is bounded by
  `OMS_WORKER_GUARD_MAX_FILES` (default 20000) and says when it truncated. The
  limits are now documented rather than implied: a reverted write, anything the
  worker reads, and anything outside the repository need process isolation a
  bash harness does not have.
- The verification gate answers at feature level, not per line of chatter:
  `scripts/check.sh` prints one `ok: <stage>` per suite and the smoke runner one
  `scripts-smoke: ok (N tests)` per shard, so a green run is ~25 lines instead of
  a few thousand. A failing stage still prints its full output, and
  `OMS_VERBOSE=1` restores everything — the detail is evidence for a failure, not
  something an agent should read (and pay for) on every pass.
- Panels reach the canonical councils: `peer-ask` and `peer-review` take
  `--tiers fast,balanced,deep` and accept a tier inside `--providers`
  (`codex:deep`), so one council can span providers and model tiers. Each target
  writes its own tier-labelled artifact, the same target twice is still refused
  (the `agy` alias included), and both tools now report how many independent
  model families answered — with a warning when they all share one, because
  agreement inside a family is replication, not corroboration. Target parsing
  and family accounting are shared with `oms consult` so the notation cannot
  drift.
- Worker authority is checked mechanically, not only stated in the brief.
  `peer-delegate` fingerprints the surfaces a worker must not touch — the primary
  worktree's tracked state, local git config, remotes, refs, and hooks — before
  and after every worker round. A change fails the run, names the surface, keeps
  the worktree as evidence, records the violation in the fail-ledger, and fails
  the executor: patch scope only ever inspected the patch, so a worker writing
  around it was invisible. This is detection, not a sandbox
  (`OMS_WORKER_GUARD_OFF=1` opts out).
- `oms consult` targets can name a tier or an exact model and may repeat a
  provider, so a panel is several models rather than one per CLI:
  `--to codex:deep --to codex:balanced --to claude:model=claude-opus-5` records
  each answer separately, and `--all --tiers deep,balanced` spans providers and
  tiers. Results are reported as "N targets answered, K independent model
  families", and a panel whose answers all share a family says so — repetition
  within one family is not corroboration.
- Worker tiers follow the role before the phase: a `decision-advisor` invoked
  under a `verify` phase resolved to the cheapest model, which is the wrong
  model for the most consequential read. Precedence is now explicit class >
  role > phase > default, role files can declare their own tier
  (`oms-model-class: deep`), `agent-call`/`agent-run` take `--operation NAME` so
  a caller declares the work phase instead of inheriting the calling script's
  label, and the route line records which rule decided
  (`class=deep (role)`).
- Patch landing is now a recoverable transaction: `patch-land` writes an intent
  row to `.oms/landings.jsonl` (patch hash, base sha, task, lease) before the
  irreversible apply and a completion row after lineage and plan finish, so a
  crash in between is visible instead of looking like nothing happened. `oms
  state` lists interrupted landings, and `patch-land --recover` decides from the
  tree whether the patch went in, records the lineage and plan completion the
  crash skipped (or releases the task and marks it abandoned), and is idempotent
  — it never applies anything itself.
- `oms run validate` grew a family registry: beyond parsing and schema drift it
  now checks the fields each reader indexes on (`run_id`, `landing_id`,
  `fingerprint`, thread `seq`/`role`, …), closed lifecycle sets (landing events,
  board status, thread roles), plan task states, and plan dependencies pointing
  at tasks that do not exist — the failure mode where valid JSON silently
  vanishes from derived views.
- Antigravity routing moves to the current Flash generation (`Gemini 3.6 Flash
  (Low)`/`(Medium)` for fast/balanced; deep stays `Gemini 3.1 Pro (High)`, the
  strongest reasoning model the CLI exposes).
- Verification that cannot go stale unnoticed: `agent-task verify` now binds a
  pass to a content-free fingerprint of the tree it passed on and to the
  contract that ran, `status` reports `verification: fresh|stale|none` (also in
  `--json`), and `close` refuses a packet whose declared verification is missing
  or stale unless `--reason TEXT` records why — closing promotes "Closed task"
  into shared memory, so an unverified close hands the next session a false
  green.
- `oms state` marks CI recorded for a different commit as STALE with the
  current HEAD and the refresh command (`ci.fresh`/`ci.current_sha` in `--json`),
  instead of printing an old green conclusion with no indication it is old.
- Cross-agent answers are checked mechanically before they count: `ma_answer_quality`
  classifies a provider reply as ok, thin, or empty (a CLI can exit 0 and return
  a banner or a clarifying question), threads label non-ok turns, `oms consult`
  falls back to one other peer when an automatically picked one fails or does
  not answer (never for a pinned `--to`, never after an outbound-gate block),
  and `--all` reports how many peers actually answered.
- `skill-doctor` rightsizes instruction files: it flags a `SKILL.md` over the
  load budget (`OMS_SKILL_WORDS`, default 900) and references/ that no SKILL.md
  links, so skills stay short routers into detail read only when relevant.
  Generated `PROJECT.md` now leads its notes with gotchas — the non-obvious
  decisions an agent would otherwise get wrong — rather than restating what the
  repo already shows.
- Cross-agent conversations (`thread.sh`, `oms thread`) and one verb to
  use them (`agent-consult.sh`, `oms consult`). Every cross-agent call used to
  be one-shot — the peer answered into an artifact and the next call started
  from nothing — so agents could not exchange context. A thread is an
  append-only transcript in `.oms/threads/<id>.jsonl` that any provider reads
  and extends: `oms consult "question"` picks a peer that is not the caller,
  attaches the active task, shared memory, and the conversation so far, records
  both turns, and prints the answer; `--all` asks every installed peer in
  parallel into one thread. `--thread ID` also works on `agent-call`,
  `agent-run`, `peer-ask`, `peer-delegate`, and `advise`, so council answers,
  delegated patch outcomes, and advisor verdicts land in the same conversation.
  Turns are budget-truncated and pass the shared sensitive-content gate before
  they can be replayed into another provider's prompt. `oms state` lists open
  threads and `oms gc` sweeps only closed ones.
- Machine-readable views for the remaining state tools: `agent-task status
  --json`, `artifact-index list|latest|failures|unresolved --json`,
  `run-ledger list --json`, `run-capsule list --json`, `data-manifest list
  --json`, and `session-handoff list --json`, all schema-1 and empty-state safe.
- `oms state` and `oms init` now cover the project harness itself, not only
  `.oms` state: applied rule styles, `PROJECT.md` state, and any agent file
  visible to git, with hand-written agent rules reported as `unmanaged` rather
  than prompting for a template. `oms init` applies the git exclusion when a
  repo got `git init` after its template (the order the bootstrap flow uses,
  where the template step cannot), reports missing or half-applied rules ahead
  of task/plan advice, and takes `--no-private`. `remove-project-template`
  points at the exclusion it leaves behind.
- Local-only project harness (`project-private.sh`, `oms project-private`): the
  agent-facing files (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `PROJECT.md`, plus
  `--path` extras) are listed in a managed block in `.git/info/exclude`, so a
  public repo carries no harness residue and the project's own `.gitignore`
  stays untouched. `apply-project-template` applies it by default
  (`--no-private` / `OH_MY_SETTING_PRIVATE_AGENT_FILES=0` opts out),
  `project-doctor` warns when an agent file is visible to git, `oms init`
  points at the fix, and delegate/admission worktrees seed the local-only
  copies so workers still read the project rules without those copies reaching
  a patch. An already-tracked agent file is reported, never silently untracked
  (`apply --untrack` stages that explicitly).
- Machine-readable views for shared state: `fail-ledger list --json`,
  `experiment-board list --json`, and `oms-run timeline --json` emit schema-1
  JSON objects, and `repo-state --json` now declares `"schema": 1`.
- The `oms` dispatcher prints a `--help` recovery hint whenever a tool exits
  with the misuse convention (exit 2), and `oms list` descriptions are joined
  to the full first sentence of each tool's header instead of a truncated
  first line.
- Tool discoverability for agents: `agent-harness` and the global rules point
  at `oms list`, `.oms` state files are documented as read-only-by-hand, and
  the skill router gains English resume triggers plus generic data-leakage
  triggers routing to `research-method` (with an `oms data-manifest` pointer
  in its skill).
- Snapshot lifecycle contracts: machine and Slurm generators now support
  `--dry-run`/`--check`, write private atomic schema-marked files, and report
  broader local hardware context. Schema-2 receipts preserve `0`/`1`/`auto`
  snapshot policy, and transactional updates refresh applicable snapshots.
- `project-doctor --strict` for CI/release gates, including filled Slurm
  partition/account, resource, log, and checkpoint requirements past draft.
- Explicit `tsp-queue enqueue --allow-noqueue` opt-in for degraded background
  execution when task-spooler is unavailable.
- Slurm cluster references now capture all partition and node records, the
  current user's `sacctmgr` associations/accounts, QOS limits, and effective
  configured CPU, memory, and time defaults without inventing missing values.
- Automatic reasoning-effort routing alongside worker model classes:
  `fast` uses low, `balanced` medium, and `deep` high effort. Codex receives a
  `model_reasoning_effort` override, Claude receives `--effort`, and
  Antigravity uses Low/Medium/High model variants because its CLI has no
  independent effort flag. Capacity fallback lowers automatic effort with the
  model tier; executor and artifact metadata freeze and record the route.

- Provider-neutral worker model routing for `agent-call`, `agent-run`,
  `peer-ask`, `peer-review`, `peer-delegate`, `plan-run`, and `advise`.
  `fast`/`balanced`/`deep` classes map to each installed CLI, roles and
  operations select a class automatically, and capacity errors permit at most
  one lower-class retry. Exact models, mappings, and fallback policy remain
  overridable; write fallback is blocked after any worktree mutation. Artifact
  rows and delegation liveness retain the resolved route, while executor souls
  freeze their model contract with provider/scope/verification metadata.
- Bounded autonomous plan execution (`oms plan-run`): atomically claims one
  scoped task, delegates it in an isolated worktree with bounded repair, and
  stops in review unless `--land` explicitly sends it through `patch-land`.
  Machine-readable plan claims, known-failure gating, signal-safe lease release,
  and focused autonomy regressions keep the controller composable and fail-closed.
- Active task verification now executes and records the mechanical command;
  skipped or failed checks remain non-green. Plan tasks can reach `done` only
  through reviewed artifact/patch evidence and the fenced landing transition.
- Failure memory includes a content-free git-state fingerprint, allowing a
  justified retry after tracked changes while blocking an unchanged dead end.
- Prompt routing uses ASCII token boundaries for short English terms and rotates
  auto-recorded task packets when a genuinely different explicit goal arrives.
- Source installation refs: `--ref` and `OH_MY_SETTING_REF` can select `edge`,
  a tag, branch, or commit. The source installer follows the origin default
  branch in edge mode and pins exact refs to detached commits.
- Transactional updates: schema-2 receipts persist the install ref, profile,
  concrete components, managed targets, and previous successful commit.
  `update --check` is read-only, link/doctor failures restore HEAD, links, and
  receipt, and `update --rollback` returns to the prior success.
- Task-scoped executor souls (`agent-executor.sh`): model-proposed behavior is
  validated and hash-frozen while machine-owned metadata retains provider,
  task lease, base commit, path scope, and verification authority. Native and
  cross-CLI executors share the same brief; repair preserves the frozen soul.
- Patch admission now enforces plan/executor allowed and forbidden paths before
  verification, with deny precedence; artifact and liveness rows carry
  executor ID and soul hash provenance.
- `advise.sh` (`oms advise`): agent-agnostic advisor pass at decision points
  (before irreversible/high-risk decisions, after repeated failures, or at a
  release go/no-go). Composes an adversarial VERDICT/RISKS/MISSING/NEXT prompt, attaches
  unresolved fail-ledger rows, defaults to the first available provider that
  is not the caller (`OMS_ADVISOR_PROVIDER`/`--to` to pin), and routes through
  `agent-call.sh` (read-only, scrubbed). Gives Codex and Antigravity the same
  decision-point advisor Claude Code has natively.

- Skill router (`skill-router.sh` + `install-claude-hooks.sh`): a Claude Code
  UserPromptSubmit hook that matches each prompt against new per-skill
  `triggers` phrases (en+ko) in `skills.manifest.json` and injects a one-line
  skill hint, so skills fire at task time instead of relying on recall.
  Precision-first: max 2 suggestions per prompt, each skill hinted once per
  session, silent on no match, system prompts (slash commands, notifications)
  skipped, fail-open, `OMS_SKILL_ROUTER_OFF=1` kill switch. install/update
  register it via an additive `~/.claude/settings.json` merge (backup +
  idempotent + refuses invalid JSON; `OH_MY_SETTING_CLAUDE_HOOKS=0` opts out)
  and uninstall removes only its own entry. Claude-only by nature; Codex and
  Antigravity keep the skill picker plus a new AGENTS.md skill-consult rule.
- Terminal-verb wiring — every create now has a crash-path close: `gc` appends
  a close event to stale open runs (no spine event in `--days`; open runs no
  longer protect their capsules from GC forever), releases the claimed/running
  plan task coupled to a dead delegation marker (the two records describing
  the same dead worker are finally joined), and sweeps abandoned change-guards.
- `patch-land.sh` feeds the shared failure memory: a rejection is recorded in
  the fail-ledger fingerprinted by patch content, a retry of a known-rejected
  patch warns first, and a later successful land resolves the entry. The land
  row append is no longer silently swallowed, and `--plan-task` alone reads
  the patch path the plan task already stores.
- `agent-plan reclaim --include-review`: opts an abandoned review back to
  ready on its own clock (`updated`, default TTL 86400s), keeping
  artifact/patch; `oms state` flags stale reviews (`OMS_PLAN_REVIEW_TTL`).
- `change-guard.sh` liveness: snapshots stamp a start time (optional
  `OMS_GUARD_PID`), `status` and `oms state` flag an abandoned guard STALE
  (`OMS_GUARD_TTL`), and the snapshot write is atomic.
- `state.sh --refresh-ci`: opt-in `ci-status record` before reading, so
  the CI section reflects the latest run in one command.
- CI `install-e2e` job: the real `install.sh` → `update.sh` → `uninstall.sh`
  lifecycle against a throwaway HOME — the installer path was previously only
  linted, never executed.

- Failure memory (`fail-ledger.sh`): durable `.oms/failures.jsonl` fingerprint
  ledger so the three agents stop repeating the same failing command across
  sessions — `record`/`check` (exit 3 on a known-unresolved failure)/`resolve`/
  `list`; sensitive commands refused. Surfaced in `oms state`.
- Delegation liveness: `multi-agent-delegate` writes `.oms/delegations/<id>.json`
  while a worker is in flight and removes it on exit; `oms state` shows live
  workers and flags dead-pid orphans (no daemon — the launcher is the writer).
- `ci-status.sh record`: appends the latest CI conclusion to `.oms/ci.jsonl`
  (deduped by sha); `oms state` shows the latest conclusion for HEAD's branch.
- `oms init` (`init.sh`): seeds the `.oms/` skeleton + `.gitignore`
  (idempotent) and prints a next-actions checklist tailored to the detected
  project type — a first move for an agent landing in a fresh repo.
- `oms gc` (`gc.sh`): `--dry-run` by default; reclaims aged transient state
  (orphaned delegation markers, archived task packets, capsules of non-open
  runs, resolved failure rows) and delegates artifacts to `artifact-index
  prune`; never touches open runs, the active task, unresolved failures, or the
  append-only board.
- `oms-run validate` now walks every `.oms/**/*.jsonl` family and flags schema
  drift (rows below a family's expected schema) — the one place a future schema
  bump is signalled — in addition to the parse check.

- Role profiles (`agent-role.sh`): named, reusable worker personas as markdown
  in `.oms/roles/<name>.md` (global fallback `~/.oh-my-setting/local/roles`);
  `list`/`show`/`resolve`/`init`. `multi-agent-delegate.sh --role NAME` prepends
  the profile to the worker brief, and an `agent-plan` task's new `role` field is
  auto-injected when delegated via `--plan-task` — so the same reviewer /
  refactorer / test-writer role can drive any of the three providers.

- `state.sh` (`oms state`): one read-only dashboard over all shared `.oms`
  state — active task goal/next, plan tasks by state with stale claims flagged,
  experiment board active/stale, current + open runs, latest artifact rows, and
  change-guard status; `--json` for machines. Answers "what is active, stale,
  or open here?" in one command instead of cat-ing five files.
- `patch-land.sh` (`oms patch-land`): the one mutating step that composes the
  trust boundary — clean-tree check → `patch-admit` ADMIT gate → `git apply` →
  land row in the artifact index → optional `--plan-task` finish. Nothing lands
  unless admission passes and the tree is clean.
- Claim heartbeat: `agent-plan.sh touch --id` and `experiment-board.sh touch
  --id` refresh a live claim's timestamp so a still-running worker is not
  reclaimed / flagged stale mid-run (the reclaim/stale TTL clock restarts).
- `scripts/oms` dispatcher, symlinked to `~/.local/bin/oms`: `oms <tool>`
  invokes any harness script by name from any of the three agent CLIs
  (`run` aliases `oms-run`); `oms list` prints every tool with its one-line
  purpose. Linked/unlinked/doctored with the install.
- `run.sh new` writes a repo-scoped `.oms/runs/CURRENT` pointer and
  `run.sh current` resolves the effective run id; `link` and the
  run-ledger/run-capsule/experiment-board auto-links fall back to a fresh
  CURRENT when `OMS_RUN_ID` is unset, so a second agent process joins the
  active run without env plumbing. Stale pointers expire
  (`OMS_RUN_CURRENT_TTL`, default 86400 s) instead of misjoining.
- Agent identity: `oms_detect_agent` (explicit `OMS_AGENT` > CLI env markers >
  generic "agent") now attributes memory notes, task bullets, board claims,
  capsules, and reconcile rows; spine link rows carry a new `agent` field
  (`link --agent` overrides; `show`/`timeline` display it).
- Delegate workers receive `OMS_STATE_REPO` — agent-memory/task/plan resolve
  to the primary repo's shared `.oms` instead of the empty throwaway
  worktree — and `OMS_AGENT=<provider>` for attribution.
- `agent-run.sh --task-id`/`--plan-task`, forwarded to the delegate for plan
  lineage and lifecycle coupling.
- AGENTS.md "Run Provenance & Coordination" is now a capability catalog with
  the `oms` invocation path; the agent-harness skill documents the plan DAG.

- `agent-plan.sh`: shared subtask DAG (`.oms/plan/tasks.json`) with per-task
  dependencies, path scope, and verify command; `ready`/`status` compute what is
  actionable now so work can be split across agents without collisions.
  `next`/`brief` emit a paste-able work brief; `next --claim --provider` is a
  pull-work primitive (exit 3 when nothing is actionable). All mutations and
  `next --claim` run under a file lock so concurrent agents cannot both claim the
  same task; adds `review`/`release` commands, a stricter lifecycle (finish only
  from claimed/running/review; a blocked task must be reopened before claim), and
  a `claimed_at` timestamp.
- `multi-agent-delegate.sh --task-id` and artifact-index lineage: every index
  row now records `base_sha` and any `task_id`, surfaced in `artifact-index list`,
  so a run traces back to the plan subtask and commit it came from.
- `change-guard.sh`: `forbidden_paths` task constraint (deny beats allow),
  documented in `agent-task.sh` help.
- `data-manifest.sh`: `--key-column` entity-overlap leakage (inchikey/scaffold/
  cluster/assay) and per-key fingerprints with `(id -> key)` mapping drift and
  empty-key counts (manifest schema 3).
- `run-ledger.sh`: each row records its gate decision (passed/skipped/recorded/
  none); `list` surfaces it.
- `project-doctor.sh`: flags an empty `## Commands`/`## Verification` once
  `PROJECT.md` is past draft.
- `LICENSE` (MIT), `SECURITY.md`, `CONTRIBUTING.md`, this changelog.
- `run.sh close [id]` + `ls --open`: mark a run terminal and list
  open-vs-closed runs; close also clears a `CURRENT` pointer naming the run so
  later tool events stop auto-joining a finished run.
- `run.sh timeline --agent NAME` / `--tool NAME`: filter the merged
  cross-stream timeline by who or which tool (case-insensitive substring).
- `experiment-board.sh list --stale` / `--owner NAME`: surface TTL-expired
  (reclaimable) claims and filter by claimer, instead of staleness only
  showing up at the next claim collision.
- `agent-memory.sh search PATTERN` (`--agent` author filter): recall over
  shared memory and pins by entry, replacing `show` cat-ing the whole file.
- `multi-agent-delegate.sh --plan-task ID` without `--prompt`/`--brief-file`
  hydrates the worker brief from the task, and without `--verify` uses the
  task's stored verify command — `delegate --to codex --plan-task t3` is now
  a complete one-liner.


### Changed
- Every install now exposes one five-skill, general-purpose catalog. Added a
  compact, language-neutral `trust-boundary` method for security-sensitive
  changes and threat models. Removed
  the project- or machine-specific `chem-bio-ml`, `ml-training`,
  `research-method`, `slurm-hpc`, and `tsp-queue` skills; their useful runtime
  commands and project templates remain available without occupying global
  skill context. Folded the `peer-ask`, `peer-review`, and `peer-delegate` skill
  front doors into `agent-harness` while retaining their authority-specific
  `oms` commands, and moved the private Slurm snapshot to `local/slurm.md`.

- The install brings the CLIs the harness coordinates instead of hoping they are
  already there: Claude Code, Codex, Antigravity, Node via nvm, uv, and now `gh`.
  Provider installation had been behind `--tools`, so the documented one-line
  install produced a harness whose council had one voice and whose
  `github-source`/`ci-status` had nothing to call; `doctor` then reported the
  missing peers as optional, which is true of the flag but not of the product.
  `OH_MY_SETTING_INSTALL_TOOLS` now defaults to 1, `--no-tools` is the explicit
  escape hatch for a machine that cannot have them, and `gh` is checked like the
  provider CLIs rather than as an optional extra. `gh` is installed without root
  — brew on macOS, otherwise the official release archive into `~/.local/bin`,
  reusing the one helper that owns that directory and persists it on PATH — with
  the release tag read from the API and a pinned fallback so a rate-limited API
  is not a failed install. Authentication stays a report, never an attempt: it is
  an interactive browser flow, and an unauthenticated `gh` is exactly the state
  where those two tools fail on their first call, so `doctor` warns and names
  `gh auth login`. That warning reads the credential locally — `hosts.yml`, or
  the token variables — rather than running `gh auth status`, which validates
  against the API: this doctor is local-only by design, and a health check that
  needs the network reports "unauthenticated" for a dropped connection. Because
  credentials live under `HOME`, the doctor fixtures now fabricate one the same
  way they already fabricate healthy Antigravity permissions, so a clean install
  is not reported as warning about something it cannot fix.

- `docs/COMPONENTS.md` is grouped by area instead of being one 56-row table. The
  Area column claimed a grouping the rows did not have — `Agent state` appeared
  in two separate blocks, as did `Peer agents` and `Maintenance` — so a reader
  who found one block had reason to believe they had seen the area. The widest
  cell was 3,695 characters, which no table renders readably, and prose that
  long had been damaged by successive insertions: the delegate entry's own main
  clause survived only as "`OMS_WORKER_GUARD_OFF=1` opts out, verifies it there"
  after the guard paragraph was spliced through the middle of it. Entries are now
  wrapped paragraphs under six area headings, the four that carried two subjects
  each were split so both halves are findable by name (delegation / repair rounds
  / worker-authority guard / depth cap, and capability snapshot / call-time model
  fallback), and the agy permission-namespace explanation moved out of `consult`
  into the entry about permissions, which had been restating its conclusion
  without the reasoning. Every original cell is preserved verbatim except those
  four; all 301 backticked identifiers survive.
- `ml-training` routes by symptom instead of by implementation subject, and the
  two peer skills that write now name the read-only alternative. The training
  index was headed optimizer / distributed / loss-masking / checkpoint /
  equivariance, so "resume does not reproduce" or "loss differs by rank" had to
  be translated into a subject first, and a wrong translation costs a debugging
  session in the wrong layer. `peer-delegate` and `peer-review` never mentioned
  each other or `consult`, so an agent that needed an opinion could land on the
  tool that edits a worktree. Skills whose references are modes or phases of one
  action — `peer-review`, `research-method`, `spec-interview` — were left alone,
  and `chem-bio-ml` already indexes by problem domain rather than by internal
  structure.
- The harness skill routes by what the agent is about to do, not by which
  subsystem a capability belongs to. Its index used to be split the way the code
  is — state-memory, plans-recovery, roles-executors, delegation-artifacts — so
  an agent had to map its own situation onto the harness's internal taxonomy
  before it could find anything, and the clusters that overlap in purpose
  (`agent-call`, `consult`, `peer-ask`, `advise` are all "ask another model
  read-only") looked like four unrelated choices. The entry is now a table of
  situations, and every row carries the authority it takes — read, worktree
  write, or repo write — because those clusters differ in blast radius, not just
  in shape, and a routing table that hides that would invite exactly the wrong
  kind of mistake. The references keep the detail and are all still linked.

- Removed the redundant `git-cli-workflow` custom skill; global policy already
  owns its complete local git/gh safety contract, and relinking removes stale
  owned skill links from all three providers.
- Converted `agent-harness` and `ml-training` into compact task routers with
  one-level references. Corrected ML guidance for semantic optimizer grouping,
  short schedules, unequal-count DDP gradients, portable DDP checkpoints, and
  opt-in static graphs.
- Minimal install is now the default: provider tools, `.bashrc` mutation,
  machine snapshots, auto-update timers, and the star prompt require explicit
  flags or `--full`; Codex plugin setup auto-detects an existing CLI. Standalone
  doctor runs treat provider CLIs and an uninstalled Codex plugin as optional
  unless strict checks are explicitly requested.
- New ML scaffolds create five core docs by default; `--full-docs` retains the
  complete 13-document scaffold and existing project files are never removed.
- Routine `status.sh` reports local paths without launching provider CLIs;
  `--verbose` opts into version and Codex plugin probes.
- Expanded shell validation to shared libraries, plugin hooks, and generated
  project checks; doctor now reports supported Bash 3.2 as healthy.
- Reduced routine harness overhead: prompt hooks no longer create `.oms` or
  active task packets for read-only questions, automatic task recording now
  requires `OMS_AUTO_TASK=1`, `update.sh` refreshes provider tools only with
  `--tools`, and the `oms list` public allowlist now also enforces dispatch so
  hidden install and hook scripts cannot be invoked by guessed filenames.
- Narrowed multi-agent review activation to explicit cross-agent review,
  release gates, and requested ML pre-training gates. Generated project loaders
  now allow clear bounded changes without waiting on unrelated draft choices.
- Reduced global `rules/global-AGENTS.md` from a harness manual to a compact policy layer:
  prompt-level provider/model ladders and routine advisor calls are gone;
  bounded model selection now lives in executable harness policy, ambiguous
  work alone triggers the spec gate, and detailed
  coordination routes through the `agent-harness` skill while parent judgment
  and executor scope fences stay.
- Split install-wide rules from the repository `AGENTS.md` overlay so working on
  oh-my-setting no longer injects the same global policy twice.
- Removed unused legacy prompt/template placeholders, consolidated duplicate
  plugin hook wrappers, and removed standalone workflow files in favor of
  their maintained skills.
- Renamed the cross-CLI tool family `multi-agent-*` to `peer-*` to stop
  colliding with generic in-app multi-agent features: `peer-ask.sh`,
  `peer-review.sh`, `peer-delegate.sh`, `lib/peer-common.sh`, skills
  `peer-ask`/`peer-review`/`peer-delegate`, and env vars `OMS_PEER_*`.
  Version 0.4 removes the deprecated `multi-agent-*.sh` shims; legacy
  `OMS_MULTI_AGENT_*` variables now fail explicitly with their `OMS_PEER_*`
  replacements instead of silently changing timeout behavior.

- MD/trigger layer strengthened so skills actually fire at task time: skill
  frontmatter descriptions now carry concrete "use when" phrases and Korean
  user wordings (agent-harness enumerates its whole surface — state/resume,
  fail-ledger, gc, patch-land, plan DAG, session handoff; git-cli, slurm-hpc,
  ops, research-method, delegate follow). multi-agent-delegate's body
  documents `--plan-task`/`--role`/`--repair`/`--no-verify` and routes the
  post-worker path through patch-admit/patch-land. AGENTS.md reframes `oms
  gc` as the crash-path recovery step and adds the new lifecycle levers
  (`oms state --refresh-ci`, `reclaim --include-review`, patch-land ↔
  fail-ledger, change-guard). Templates call tools via the `oms` dispatcher;
  README.ko.md mirrors the EN condensed structure; timeout env knobs
  documented in COMPONENTS.

- README "What's Inside" is now an eight-row capability table; the full
  per-script catalog moved to `docs/COMPONENTS.md` (no scripts removed). The
  task plan is grouped under "Agent state", not "Memory".
- Auto-update trigger defaults to **check-only** (records availability) instead
  of auto-applying; opt in with `OH_MY_SETTING_AUTO_UPDATE_MODE=apply`.


### Removed
- `scripts/backup.sh`, an orphan: not a public `oms` tool, undocumented,
  called by nothing but its own test, and superseded by update.sh's
  transactional snapshot/rollback of managed targets.
- Shared-state files are replaced with a same-directory rename. The
  task-packet and memory-summary writers staged their scratch under TMPDIR
  and `mv`'d it over the target; with TMPDIR on a different filesystem than
  the repo (tmpfs /tmp against an ext4 checkout — the ordinary case) that
  degrades to copy+unlink, and every concurrent reader — another agent
  session, the work-journal observer, repo-state — had a window where the
  file was empty or truncated. `agent-task status` answers `status: none`
  with exit 0 for exactly that window, the most plausible mechanism behind a
  load-dependent lifecycle-test flake (diagnosed with an advisor pass, whose
  capture-first assertion prescription is also in). gc now reclaims a
  crashed writer's `.oms-replace.*` scratch after an hour, and leaves fresh
  scratch to the writer that may still hold it.
- The default advisor and consult peers exclude the *detected* caller. Both
  pickers excluded `${OMS_AGENT:-}`, which interactive sessions never
  export, so an empty caller made the exclusion loop a no-op: a Claude
  session asking for an outside read got Claude — replication presented as
  independence, observed live when a flake advisory routed to the session's
  own family. One shared `oms_peer_caller` (OMS_AGENT when set, detected
  session identity otherwise, unknown excludes nothing) now feeds both, with
  `--to`/`OMS_ADVISOR_PROVIDER` overrides and the last-resort self-advice
  fallback unchanged; `tests/advisor-routing-smoke.sh` pins the contract as
  its own gate stage.
- Doctor counts unindexed artifacts with the same grace window `prune --files`
  deletes with. A live provider call writes its artifact before the index row
  lands, so the age-blind count warned about in-flight council runs and then
  prescribed a command that correctly deleted nothing — doctor complaining,
  the remedy shrugging, every time an ask/review was still executing. Prune
  also now says how many recent unindexed files it kept inside the grace
  window, so "deleted 0 orphan file(s)" explains itself.

- Three functions no dead-code sweep had caught, because nothing referenced them
  from anywhere including the tests: `oms_worker_surface_fingerprint` (one
  aggregate digest over every worker surface, superseded by the per-surface
  capture that lets a violation name what moved — the comment explaining that
  reason was left orphaned below it), `oms_capability_supports_effort`
  (superseded by `oms_capability_clamp_effort`, which answers the same question
  and maps onto the scale), and `ma_wait_stdin_file`.

- GitHub Release publication, release-only checksum tooling, documentation,
  and CI contracts. Installation now uses the repository source channel; exact
  tags, branches, or commits remain available through `--ref`.

- Deprecated `workflows/{spec-first,slurm-hpc,new-server}.md`, their global
  workflow link, and `multi-agent-{ask,review,delegate}.sh`. Upgrade cleanup
  restores the newest user workflow backup and preserves foreign targets.


### Fixed
- The smoke suite's source-state leak check no longer fires on the live
  session's own Work Journal writes. The `.oms` fingerprint excluded only
  `hooks/`, but the journal's turn boundaries (this cycle) rewrite
  `work-journal/index.json`/`index.sqlite3` on every prompt the agent running
  the suite submits — a run from an adopted repo failed with a fingerprint
  mismatch that had nothing to do with the change under test. `work-journal/`
  joins `hooks/` as an ambient-written subtree; tests exercise the journal
  only through temporary repos, so no coverage is lost.
- An existing project `GEMINI.md` is kept in sync with the other loaders.
  Antigravity reads it as a directory rule file and prefers it over
  `AGENTS.md`: verified live in a repository whose `AGENTS.md` carried the
  ml loader while a leftover `GEMINI.md` still carried general — agy
  reported the general template while Claude Code and Codex followed ml.
  One CLI silently obeying rules the other two retired is exactly what this
  project exists to prevent. The template now adopts `GEMINI.md` as a
  managed file when the project already has one (so the retired block is
  removed and the new loader written), and never creates one otherwise —
  agy reads `AGENTS.md` fine, so a new project needs no third loader.
- `GEMINI.md` stays a per-project harness file, and a test now pins it.
  An earlier entry in this same unreleased cycle dropped it from the
  default lists (project-private hiding, worktree seeding, template dedup)
  on the belief that no supported CLI reads a project `GEMINI.md`. That was
  wrong: Antigravity's own bundled rules documentation lists `GEMINI.md`,
  `AGENTS.md`, and `.agents/rules/*.md` as the directory-based rule paths it
  reads hierarchically. The practical risk was a project `GEMINI.md` no
  longer being hidden from git by default — agent context leaking into a
  public repo — and an agy worker in a delegate worktree losing project
  rules. Nothing pinned the contract, so the removal passed the gate;
  `tests/scripts-smoke.sh` now asserts the default harness-file set.
- Switching a project's base style now retires the previous one. Managed
  rule blocks are per-style, so applying `ml` over `general` left both in
  place and the agent read two loaders with conflicting rules — found by
  applying the ml template to a real research repo. Only the mutually
  exclusive base styles (general, ml) are replaced; the slurm overlay
  follows machine detection and is removed only by an explicit
  `remove-project-template.sh slurm`. The ml and slurm templates also point
  at `oms generate-slurm-reference` instead of the retired name.
- Session-handoff digests land in the project repo, not the harness checkout.
  The default output directory was the oh-my-setting checkout's own
  `.oms/handoffs/`, while the Work Journal's newest-handoff pointer scans the
  project's — every capture from another repo was invisible to the daily
  digest. `capture` now resolves the repo containing `--cwd`; `list`/`show`
  resolve `OMS_STATE_REPO`/`$PWD`.

- `skill-doctor` now checks the shared `~/.agents/skills` root and detects a
  duplicate name split across Codex's product-specific and shared overlays.
- `oms init` no longer misses exposed agent files when `grep -q` closes its
  status pipe after the first match. Under `pipefail`, the still-writing
  producer could receive SIGPIPE and invert the condition, so the late-`git
  init` recovery sometimes skipped `.git/info/exclude` only under CI timing.
  The status command now completes before its captured output is inspected.
- Peer-review mechanical verification now runs without the review provider's
  model-class, operation, or reasoning environment. A deep review gate could
  previously make an otherwise clean routing test observe the review phase and
  fail, even though the verifier was not itself a reviewer call.
- The residue scan sees flock lock files. It only ever walked mkdir-path lock
  directories, so a machine holding 12,427 flock lock files was told it had
  zero — which reads as "nothing here" rather than "this kind is not
  removable". They are permanent by design: unlinking a released flock file
  lets a waiter on the old inode and a new arrival on a fresh one both hold the
  lock. So doctor reports the count as a note, never a warning, and cleanup
  still leaves them alone. A large count means a run leaked its lock dir into a
  real HOME — a test without `OMS_LOCK_DIR` — not a broken install. The
  cleanup regression also builds its dead lock through the real acquire path
  now; the hand-made fixture is what let the gap hide.
- Provider-call accounting survives artifact retention. Duration and
  provider-reported tokens were readable only by parsing the artifact body, so
  deleting stale artifacts erased the record of what those calls had cost -
  pruning 360 leaked test artifacts this release took the parseable base down
  with them. The index row now caches both at write time, reusing the telemetry
  module rather than copying its regexes, and telemetry prefers the cached value
  while still parsing for rows written earlier. Artifact coverage still drops
  honestly when a file is gone; the numbers do not.
- Skill linking no longer lets quiet `grep` turn an enabled skill into a
  disabled one. The membership check used `printf | grep -q` under `pipefail`;
  when grep found an early match and closed, printf could receive EPIPE, invert
  the condition, and unlink that enabled skill. It surfaced as an intermittent
  doctor failure with `tsp-queue` missing only from Antigravity. The captured
  manifest is now CRLF-normalized once and passed to grep as a value, with a
  list larger than the pipe buffer pinning the behavior.
- The source-checkout leak guard names the paths that moved. It compared two
  opaque digests, so each time it fired it destroyed the evidence it had just
  detected — three occurrences in one day, none diagnosable afterwards. It now
  keeps a per-path manifest and prints the difference, verified by injecting a
  transient file and watching the guard report it by name.
- Entrypoints that write install state answer `--help` and refuse anything else.
  `link.sh` ignored its arguments and ran, so `link.sh --help` relinked a live
  install and moved canonical ownership to whichever checkout was asked for help
  — the receipt names an owner, so that is a transfer, not a no-op. It happened
  during this release's own analysis: 78 stray backup symlinks across the three
  agent skill roots, snapshot modes reset from `auto` to `0`, the rollback commit
  lost, and `doctor: failed`. `install-hooks.sh` had the same shape.
  `check-bash32.sh` exited 127 on `--help` because the file-argument form it
  gained this release treated the flag as a path, and `check-python.sh` and
  `skill-doctor.sh` had no usage at all. A regression pins the rule for all five.
- The Windows install could not copy a single skill. Windows Python writes text
  streams with CRLF, so every value bash reads back from a helper arrives with a
  trailing carriage return — command substitution strips the newline and leaves
  the CR. `link.sh` built `custom-skills/oh-my-setting-ops\r` from a manifest
  read and the copy failed on a source that was right there, reporting one
  unlabelled line naming a directory that plainly existed. Reproduced locally
  byte for byte, and the same defect was latent in every state word and path the
  install path reads back: a managed state of `current\r` matches no case branch,
  and `auto-update` runs from a timer where a CR would read as a foreign checkout
  and silently skip. Stripped at each point of consumption in the documented
  Windows lifecycle (`link`, `doctor`, `status`, `auto-update`, `oms`, and the
  install contract, including the managed-copy helper). The regression simulates
  a CRLF `python3`, so it fails on any platform rather than only on a Windows
  runner; verified to fail with the fix removed.
- The install lifecycle fixture compared paths that were the same directory
  spelled two ways. macOS `TMPDIR` ends in a slash, so the mktemp template left
  `//` in every derived path while the installer recorded `pwd -P` output with
  none; Git Bash reaches one directory both through its POSIX mount and through
  the drive-letter form. Both spellings failed ownership comparison. `HOME` and
  the checkout are now resolved once, the way the installer resolves them. GNU
  mktemp collapses the `//` and BSD mktemp does not, so this cannot be reproduced
  on Linux — the fixture asserts its own paths are normalized rather than letting
  the cause surface three assertions later as "managed target mismatch".
- `managed-target.py` failures name the operation and what was wrong with the
  path. `FileNotFoundError(path)` prints as nothing but the path, which is
  exactly how the first Windows failure arrived: unreadable.
- The gate split is a flag, not an environment variable. `OMS_CHECK_LINT=0 bash
  scripts/check.sh` exports into every descendant, so CI's smoke job leaked it
  into the suite it was running: one test asked for a gate that runs nothing and
  was refused, and the missing-shellcheck test skipped the check it exists for
  and recursed through every suite instead of failing fast — breaking the "no
  recursion" promise in its own comment. `--lint-only`/`--no-lint` reach only the
  process they are passed to. The condition is reproducible locally by exporting
  the old variable, which is how the fix was confirmed.
- The delegation liveness marker is written atomically. It was written through a
  shell redirect, so the file was created and truncated before the writer ran —
  and this marker exists precisely so another process can read what was running
  after a delegate dies abruptly. Any reader arriving in that window got a JSON
  error on the one record of the crash. Found as a flaky gate under parallel
  shards, which is the same race with a wider window; a sweep for the pattern
  found no other published state file written this way.
- Bash 3.2 could not parse `scripts/lib/peer-common.sh`, so every peer tool was
  dead on macOS while Linux stayed green — and CI said so, in the one job that
  has since been reworked. The cause is narrow and now pinned: bash 3.2 cannot
  parse a here-document inside `$( )` whose body holds an odd number of
  apostrophes, even behind a quoted `<<'PY'` delimiter, because its command
  substitution scanner still reads the body looking for the closing paren, takes
  the lone quote as the start of a literal, and swallows the `)`. A prose
  "operator's" in an inline Python heredoc was enough. Confirmed against real
  bash 3.2 in all four directions (apostrophe inside `$( )` fails; balanced
  apostrophes pass; the same heredoc outside `$( )` passes; odd double quotes are
  irrelevant). `check-bash32.sh` now rejects the construct statically, so every
  push catches what previously only a macOS runner could, and the whole shipped
  file set is verified to parse under a real 3.2.
- Locks stopped being keyed to `XDG_CACHE_HOME`. The comment directly above the
  function has always said why — an interactive session (set) and a cron session
  (unset) compute different lock dirs for the same state file and both enter the
  critical section — and `auto-update` runs from a systemd user timer, so the
  asymmetry is not hypothetical. The motive was one hermetic `check.sh` run, which
  `OMS_LOCK_DIR` now provides without the production path depending on an ambient
  variable it does not control. The existing stability test covered only
  `XDG_RUNTIME_DIR`; it now covers both, and neutralizes the sanctioned override
  first so the assertion cannot pass trivially.
- `oms-run validate` reported a healthy run index as invalid. Two unrelated
  families are both named `index.jsonl` — `artifacts/index.jsonl` is read by
  `kind`, `runs/index.jsonl` is the run-capsule roll-up read by `id` — and the
  contract was keyed on the basename, so it demanded `kind` from every capsule
  row. Matched by directory now, the way threads already were. Found by running
  the restored BSD fixtures, not by the gate.
- The machine snapshot names the distribution and the CPU model again. The
  portable rewrite reduced OS to `Linux-6.8.0-x86_64-with-glibc2.39` — the kernel
  line a second time, distro gone — and CPU to `x86_64`, which is the answer to a
  question nobody asked of a hardware snapshot. `/etc/os-release` and
  `/proc/cpuinfo` (then `sysctl machdep.cpu.brand_string`) are read first and the
  portable form is the fallback; Windows support is unaffected. The regression
  injects both sources as fixtures, because asserting that a `- CPU:` label
  exists is what let the content vanish.
- `ma_answer_quality` no longer fails open. Extracting the classifier from an
  inline heredoc to `lib/answer-quality.py` created a failure mode that could not
  exist before: a missing file or a python error left the verdict empty and
  `${verdict:-ok}` counted every answer as real — including the provider refusal
  text this checker was written to catch after a council reported two independent
  families when one had spoken. An unrunnable checker is now named on stderr and
  reported `blocked`.
- An absent managed target reports `missing` instead of `foreign`. Calling a file
  that is not there "someone else's" was untrue, and answering it through the copy
  inspector cost a python3 process per probe (~25ms measured) — doctor and status
  probe every managed target on every run, most of them absent on a partial
  install.
- `install-tools` reads the `gh` credential locally instead of calling
  `gh auth status`, which contacts GitHub. Same reason the check was made local in
  `doctor`: a captive or offline network should not stall the tail of an install
  over a note.
- Reinstalling can repair the managed `python3` shim it created. If the
  interpreter behind the shim moved, the PATH probe failed and the installer then
  refused to touch the shim and exited — no reinstall could fix what an install
  had written. A shim matching the managed shape is replaced; anything else at
  that path is still the user's launcher and is left alone. The ownership test
  moved to `platform.sh`, which is all `install.sh` sources when it decides.
- `oms` validates the receipt it falls back to and says so when nothing resolves.
  A copy install has no link to follow, so the dispatcher reads `source_root`
  from the receipt; it now requires the same schema-2 shape as the rest of the
  harness, and a failure names the broken contract instead of reporting a missing
  file for whichever subcommand was asked for.

- `doctor` no longer calls every current memory database invalid. It asserted
  schema version 2 as a literal while the helper had moved to 3, so any
  repository that had used memory reported `warn: memory database is invalid`
  and was told to run `rebuild` — which writes version 3 again, leaving advice
  that could never clear the warning. The expected version is now read out of
  `lib/agent-memory-db.py`, the file that writes it, so the two cannot drift
  again. The existing tests could not catch this: the warning path is exercised
  with a file that is not a database at all, and the clean-state check never
  built one, so nothing ever compared the doctor against a database the tool had
  actually produced. A test now does exactly that. Noticed only by running
  `doctor` after an install update — the gate (`check.sh`) never looked.
- The smoke suite's source-leak check no longer fires on the agent session that
  is running it. It fingerprints `.oms/` at shard start to catch a test writing
  into the checkout, but `hooks/` is the one subtree the live session writes on
  its own schedule: `UserPromptSubmit` appends a `route` event and `Stop` appends
  a `turn_guard` event to `hooks/events.jsonl`. So an agent that runs the gate in
  the background and then answers the user fails its own gate with "smoke suite
  mutated the source checkout .oms state" — a guaranteed false alarm in ordinary
  operation, and the reason this was chased twice. The event was timestamped
  three seconds inside a shard while the checkout's state was provably unchanged
  at the end, which is what a false alarm looks like: the check cannot tell a
  leaking test from the agent it is protecting. `hooks/` is now excluded, verified both ways against a copy of
  real state — an appended hook event is ignored, a file dropped anywhere else
  is still caught.
- `agent-memory recall` no longer presents a resolved failure as an open one. A
  resolution is its own append-only row carrying nothing but the fingerprint it
  clears, and the index parser was written against guessed field names — it
  looked for an event called `resolve` and a key called `state`, while
  `fail-ledger.sh` writes `resolved` and `state_fingerprint`. The resolution row
  therefore had no body, was dropped as empty, and every fixed failure stayed in
  the index looking live; recalling a solved problem as an open one is worse than
  not recalling it. Resolution is now folded in over two passes, a later failure
  on the same fingerprint re-opens it (the last event wins), the ledger's own
  kind distinguishes a failing verification contract from an arbitrary command,
  and a regression test covers all three states. Measured live against this
  repository's own ledger, which is where the defect surfaced.

- The capability refresh stopped asking each CLI for `--help` a second time.
  `model-doctor` already had that output, so the refresh added a duplicate
  invocation of every installed provider — slower everywhere, and in the test
  suite it turned fixture runs into real CLI calls, which made unrelated
  timing-sensitive tests fail at random. Caught by the suite failing twice on
  two different tests while three runs of the pre-capability commit passed. The
  doctor now hands its help output over, and three consecutive runs are clean.
  Routing's own binary-identity check is memoised per process and uses `stat`
  rather than starting a python interpreter.
- The worker guard was blind to new source files in any repository with a large
  ignored tree. It spent its entry budget in path order, so a real project whose
  `data/` and `runs/` hold tens of thousands of ignored files exhausted the cap
  alphabetically and never reached the handful of untracked source files — the
  exact places a stray worker write lands. Untracked-but-not-ignored paths are
  now scanned first, so truncation can only ever drop ignored churn, and the
  message says which class was cut: reaching the cap inside the ignored tree is
  a note, failing to cover the untracked files is a warning that coverage is
  partial.
- `peer-delegate` says when the caller's tree is dirty. The worktree is built
  from HEAD, which is the right isolation and was completely silent: a brief
  written about code the caller has on screen can describe something the worker
  will never find, and the whole round is spent against a tree that does not
  contain the problem. The count is printed once and recorded in the artifact,
  so whoever reviews the patch later knows which base it was written against.
- `peer-delegate` no longer reports a worker that could not act as a clean run.
  A CLI denied a tool it cannot prompt for exits 0 having printed only its
  refusal, and the empty patch that follows looks exactly like honest work on an
  already-correct tree. The worker status is now 126 ("found but could not
  execute"), the reason is quoted, and — like a missing CLI — no repair round is
  spent, because no rewording of a brief grants a permission.
- Landings are now serialized per repository. Everything from the clean-tree
  check through `git apply` was a check-then-act on the shared working tree with
  no lock, so two agents could both be admitted against the same base and both
  apply — each reviewed without the other's changes. A second lander is refused
  outright rather than queued, because the tree it was admitted against is the
  one the first lander is changing. `oms_hold_file_lock` holds a lock for the
  rest of a process, which `oms_with_file_lock`'s subshell cannot do when later
  steps need variables the earlier steps set.
- A council counted a provider refusal as an answer. Antigravity's headless mode
  cannot prompt for a tool permission, so it auto-denies anything outside
  `permissions.allow`, exits 0, and prints only its own explanation — text
  declarative and long enough to pass every answer-quality rule. The last live
  audit therefore reported "2 answered, 2 independent model families" when one
  provider had spoken. Answer quality now classifies a body that is *entirely*
  CLI diagnostics as `blocked` (an answer that merely discusses permissions is
  untouched), keeps it out of the answered and family counts, and quotes the
  provider's own reason so the operator knows what to fix. `doctor` reports the
  same thing before a call is spent, by checking whether antigravity's
  allow-list covers the commands a repository read needs. Probing the CLI
  showed a curated command list cannot work — a `command` rule is matched
  against the whole command line, so the first `cd x && rg y` a peer runs is
  denied — while `command(*)` is not the write authority it appears to be:
  under `--sandbox`, which is how this harness invokes agy, escaping to write
  needs a separate `unsandboxed` rule. The check now asks for `command(*)` plus
  `read_file(*)` instead of an unwinnable list of commands.

- Antigravity never received its prompt. `agy --print` takes the prompt as its
  value (`--prompt` is an alias), so a prompt piped on stdin was ignored and the
  next flag became the prompt — every antigravity answer was a reply to the
  literal string `--sandbox`, in councils, reviews, and delegated writes alike.
  The prompt is now passed as the flag value.
- A landing no longer reports `complete` when its records did not land: a failed
  lineage row or plan finish leaves `applied-pending-receipt`, which `oms state`
  shows and `patch-land --recover` retries until both records exist.
- `patch-land` rechecks the base commit and clean tree immediately before the
  apply and refuses when either moved during admission, so what lands is the
  combination that was verified.
- Antigravity model routing follows the published benchmarks: 3.6 Flash wins
  every coding and agentic suite against 3.1 Pro (SWE-Bench Pro, DeepSWE,
  Terminal-Bench, MLE-Bench) at roughly twice the speed, and Pro keeps only a
  narrow pure-reasoning lead, so all three tiers now use the 3.6 Flash variants.
- `model-doctor --live-models` no longer reports every Antigravity route as
  missing: the CLI lists its catalog as slugs (`gemini-3.6-flash-low`) while
  naming the same model `Gemini 3.6 Flash (Low)` on `--model`, so the comparison
  now normalizes both sides. The smoke fixture printed display names and hid the
  mismatch; it now uses the notation the real CLI emits.
- Receipt-owned branch and detached auto-updates now share `update.sh`'s
  rollback transaction instead of maintaining a second half-linked path.
- `update.sh --tools` now requests real provider CLI and uv upgrades instead of
  silently accepting already-installed binaries.
- `peer-ask --repo` now keeps its default artifacts under the selected state
  repository instead of leaking them into the caller's working directory.
- `fail-ledger` now accepts the documented `--repo` option and honors
  `OMS_STATE_REPO`, matching the other shared harness state commands.
- Removed the unused read-executor surface: executors are now write-worktree
  contracts only. `--mode worktree-write` remains an unadvertised compatibility
  no-op for existing callers; legacy `mode: read` metadata stays inspectable
  and retireable but cannot validate, start, or delegate.
- Mixed read/write requests such as `review and fix` now route to an isolated
  write worker instead of stopping at a read-only pass.
- Peer quorum lists reject duplicate providers after canonicalizing the `agy`
  alias, preventing one CLI from counting as multiple independent reviewers.
- Capacity fallback now treats ignored files as worktree mutations, recreates
  Antigravity read isolation before retrying, and removes ignored verification
  byproducts before repair.
- Dry-run and export-only passes validate their provider route and record the
  selected model; unknown Antigravity variants no longer claim an inferred
  reasoning effort that the CLI did not expose.
- Plan-bound executors can run through `plan-run` against their exact claimed
  provider and lease. Creation rejects invalid plan claims, signal cleanup
  preserves review evidence, and known failures key on resolved contracts.
- Legacy executor metadata without reasoning fields now honors an explicit
  caller effort instead of silently replacing it with automatic effort.

- Aligned advisor and spec gates across global rules, skills, templates, docs,
  and prompts: routine completion and clear bounded changes no longer trigger
  mandatory advisor/interview workflows.
- Hardened install ownership and parity: foreign symlinks round-trip through
  backup/restore, foreign doctor calls delegate to the canonical implementation,
  plugin identity uses the full marketplace ID, stale/missing expected plugins
  fail health checks, and auto-update refreshes hooks/plugins before reporting
  success. Repeated relinks preserve restoration backups, scheduled updates keep
  hook/plugin opt-outs, and unlink accepts pre-split global-rule links.
- Signal cleanup now terminates the full provider subprocess tree, preventing a
  cancelled read-only call from retaining output pipes until its timeout.
- GC now counts an empty compacted failure ledger as zero instead of producing
  a duplicate `0` value and an integer-comparison warning.
- `link.sh` now removes dangling skill links owned by the checkout (left
  behind when a skill is renamed or removed), so renames like
  `multi-agent-*` -> `peer-*` do not strand old links in agent skill dirs.
- Crash-atomicity where the harness diverged from its own tmp+mv standard:
  the `.oms/runs/CURRENT` pointer (read locklessly by every auto-linking
  tool), the change-guard snapshot, and `artifact-index prune` (now an atomic
  replace at the symlink target instead of truncate-in-place).
- Provider/verify timeouts escalate to SIGKILL via `--kill-after` (a worker
  that traps SIGTERM no longer survives the bound; probed for busybox), and
  `OMS_REQUIRE_TIMEOUT=1` refuses to run unbounded when no timeout binary
  exists instead of only warning.
- Run-id entropy no longer degrades to a bare pid when `/dev/urandom` is
  unreadable (pid+time+`$RANDOM` mix), and a failed urandom read no longer
  yields an empty suffix.
- Lock fallback under real contention and delegate SIGKILL recovery are now
  covered by tests (`OMS_LOCK_FORCE_MKDIR` two-writer race; `kill -9` mid-
  delegate → `gc` sweeps the orphan marker and releases the plan task).

- `patch-admit.sh`: a worktree apply failure was swallowed (`|| true`), so the
  syntax/verify gates could pass against the UNPATCHED tree — now recorded as an
  `apply-worktree` FAIL and the gates are skipped. numstat parsing split on
  whitespace (paths with spaces escaped the syntax gate) — now tab-delimited.
  The verifier-integrity gate was bypassable with `cd`/absolute `--verify`
  spellings — now matches by path and basename and also protects common build
  entrypoints (Makefile, package.json, pyproject.toml, …).
- bash 3.2: `multi-agent-review.sh` used `declare -A` (verdicts/`--gate` died on
  macOS) — replaced with newline-delimited records; `change-guard.sh begin`
  aborted under `set -u` with no `--allow` (unguarded array expansion) — fixed.
- `experiment-board.sh`: a stale-claim reclaim kept the dead original owner
  (broke `--owner` and attribution) — a (re)claim now reassigns the owner while
  touch/start/finish keep it.
- `multi-agent-common.sh`: an agy isolated read worktree leaked on
  INT/TERM/HUP — its temp dir is now residue-marked (prefix `oh-my-setting-*`)
  so `cleanup.sh`/doctor reclaim a signal-leaked worktree.
- `multi-agent-delegate.sh`: `REPO` is normalized to the git worktree root, so
  `--plan-task` verify hydration no longer silently drops when run from a
  subdirectory; the hydrated-brief temp file no longer leaks on a hydration
  failure.
- `run.sh ls --open`: applied the open filter before taking the last N,
  hiding older still-open runs — now filters first, then slices.
- CI (`test.yml`): added a static bash-4ism gate (`declare -A`/`mapfile`/case-
  conversion) and put `scripts/oms` under shellcheck and macOS `bash -n`, since
  `bash -n` alone let runtime-only bash-4 constructs slip past.

- `patch-admit.sh` records each admission in the artifact index, so the report
  survives `artifact-index.sh prune --files` (which deletes unreferenced files
  under `.oms/artifacts/`); and it now fails closed when a patch modifies its
  own verifier (e.g. rewriting `scripts/check.sh` to self-certify), overridable
  with `--allow-verifier-change`.
- `change-guard.sh check` includes changes committed after `begin` (diffs the
  stored begin-HEAD against HEAD), so an agent that commits no longer escapes
  the allow/deny path scope; the stored begin-head is finally read.
- Run-cluster state (spine, default ledger, capsules, board, manifests,
  reconcile) anchors to the git worktree root instead of `$PWD`, so a
  subdirectory invocation no longer forks a second `.oms`; every run tool now
  also drops the `.oms/.gitignore` guard on first write.
- File locks live in a fixed `~/.cache/oh-my-setting/locks`: an interactive
  and a cron/ssh agent no longer compute different lock dirs (via
  `XDG_RUNTIME_DIR`) for the same state file, which defeated mutual exclusion.
- `doctor.sh` certifies symlink identity, not existence: a config or skill
  link resolving to a foreign/stale target fails as "linked elsewhere"
  (regular files where a link is expected also fail).
- bash 3.2: `declare -A` in the skill-doctor duplicate check aborted the whole
  check on macOS; replaced with a portable dedup.
- Provider namespace is canonical: `agy` normalizes to `antigravity` in
  `agent-run.sh` and `agent-plan.sh` claims; unknown provider names are
  rejected instead of polluting the board.
- Verify commands in `multi-agent-delegate.sh` and the review `--gate`
  backstop are bounded by `OMS_MULTI_AGENT_VERIFY_TIMEOUT` (default 10m); a
  hung test suite fails the run instead of wedging it forever.
- Antigravity read passes run in an isolated detached-HEAD worktree (or a
  scratch dir outside git): agy has no file-write-blocking flag, so stray
  writes are discarded instead of reaching the caller's tree.


### Security
- `data-manifest.sh` leakage fails closed when a recorded split file, id column,
  or key column is missing; manifest names reject path traversal.
- `run-ledger.sh` blocks a sensitive-looking gate skip `--reason` and no longer
  echoes the raw reason to stderr.
- CI workflow runs with `contents: read` permissions.


## [0.3.0]

- Baseline: cross-agent harness (Codex/Claude Code/Antigravity) with project
  templates, multi-agent review/delegate, run ledger/capsule, data manifest,
  Slurm/HPC helpers, and shared memory.
