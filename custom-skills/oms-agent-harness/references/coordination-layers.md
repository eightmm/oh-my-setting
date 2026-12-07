# Coordination Layers

A team has Provider Leads and leaf Workers. One Lead holds Main responsibility
for its Room and integration target. Main authority, provider identity and a
[worker role](roles.md) are separate: a label or model grants no capability.
New native Codex, Claude and AGY panels use this Main Lead without opening a
second Lead for its own provider. Retained sessions and gateway-backed Pi keep
their existing topology.

| Layer | One line | Count |
|---|---|---|
| Main Lead | Holds Main authority. Plans, assigns, reviews, decides. Produces nothing. | One per Room and integration target |
| Other Provider Lead | Runs one assignment with native children and integrates it. | As needed within the Main's scope |
| Leaf Worker | Producer. Does one bounded task in one role and returns evidence. | As capacity allows |

These layers apply while a team runs: a panel Main, or a session the user asked
to act as control tower. A solo session with no team does its own work and
follows the ordinary allocation in
[delegation-artifacts.md](delegation-artifacts.md).

## Who does what

| Function | Main Lead | Other Provider Lead | Leaf Worker |
|---|---|---|---|
| Goal, scope, acceptance criteria | Owns, with the user | Follows the assignment | Follows the brief |
| Split and order work | Across teams and providers | Inside its assignment | Proposes a split to its parent |
| Assign work | Managed workers and other Leads; native children only with proven leaf isolation | Native children within the inherited child boundary | None |
| Read source | Returned evidence and decisive text | Its assigned scope | Its task |
| Edit repository files | None | Small integration or unblocking edits in scope | Assigned paths, write roles only |
| Review results | Evidence review, independent gate | First review of child results | Reviewer roles, in a separate context |
| Verify | Integrated result, recorded checks | Its integrated scope | Checks named in the brief |
| Admit, accept, finalize | Owns | None; reports to Main | None |
| Commit, push, land, install, publish | With user authority | None | None |
| Talk to the user | Owns | Through Main | Through its parent |

## Main Lead manages

Main decides; workers produce. Main runs OMS commands, reads returned results
and the decisive part of a diff, runs deterministic verification commands,
admits and applies worker patches with `oms patch-admit`, `oms panel --accept`
or `oms patch-land`, and reports to the user. It writes no code, test, document or
configuration and makes no repository edit, including small ones.
Its own provider's work goes directly to OMS-managed Plan or role workers.
Canonical Plan work keeps the existing Plan claims and `plan-run` checks.
Main may spawn native children directly only when their host proves leaf
isolation: Main owner, Room participant, approval, lease and publication
authority must not pass to the child, and OMS child markers and the assigned
scope must be enforced. A leaf-role prompt or native depth label alone does not
prove this boundary. The current Main native launch path does not establish
that proof; use managed workers. Other provider Leads retain the child boundary
established by their OMS launch. Native child output alone is not task
acceptance. Review results independently; holding Main responsibility does not
make a writer its own gate.

| Main needs | Route |
|---|---|
| A code, test, document or configuration change | `oms panel --dispatch builder`, `refactorer` or `documenter` with `--access write`, or a Lead `--task` |
| A fix for a failed check or review finding | `oms panel --continue TASK_ID --brief-file F` to the original writer |
| A merge conflict or glue between slices | `oms panel --dispatch integrator --access write --scope PATH` |
| Source reading beyond the returned evidence | `researcher`, or `scholar` for literature |
| A design choice or its failure modes | `architect`, `advisor` or `critic` |
| Requirement-by-requirement closure | `verifier`, then `oms peer-review --gate` |
| A deterministic check | Run it directly; it needs no paid seat |

Two exceptions, both visible:

- The user tells Main to make a specific change itself. Main makes that change
  only and records it in the Room as a `--kind status` message. A Claude Code
  Main's edit tools are refused inside the managed repository unless the user
  started the panel with `OMS_MAIN_WRITE_GUARD=0`; otherwise the user edits.
  Brief files go to session scratch or `TMPDIR`, outside the checkout.
- No worker can start (no provider, capacity or authority). Main reports the
  blocker to the user and waits; it does not do the work quietly.

Size alone is no reason for Main to edit.

## Main identity and handover

New native launches record `panel_coordination=lead-main` and
`panel_main_lead_provider` while retaining `panel_role=main`, the existing Room
participant, lifecycle attempt and ownership checks. On this marked Main,
plain `--orchestrator PROVIDER` reuses the Main when PROVIDER is its own provider;
`--focus-orchestrator PROVIDER` focuses that Main. Native Lead-input, result,
account and model selectors cannot use this path to create a proxy or send a
task to itself. Use its own workers instead. Claude/AGY `--task-id` keeps its
existing managed `plan-run` route; Codex canonical work can use
`oms plan-run --to codex --id ID`. Existing same-provider Lead receipts remain
readable, and unmarked sessions keep their prior behavior until a normal restart.

Switch Main only through the existing explicit, checked Main swap. Preserve
Plan, Room, approvals and retained result evidence. A provider timeout or quota
reading does not elect a successor or revoke the current owner's authority.

## Provider Lead leads one team

Another Lead owns one assignment from Main at a time: plan the slice, brief native
children with a role, disjoint paths and checks, wait, review their evidence,
integrate inside the assigned scope, run the scope's checks and report.

- Substantive work goes to children. The Lead's own edits stay small:
  integration and unblocking inside its scope.
- Without native children on that provider, the Lead does the slice itself as
  its worker and says so in the report.
- A Lead returns the decision to Main when the assignment needs a wider scope,
  paths another team holds, another provider or an OMS-managed worker, new
  permission or spending, or acceptance and landing.
- Report changed paths, evidence, checks run and skipped, blockers and
  unverified child access. A report is not acceptance.

## Leaf Worker produces

One role, one bounded task, the access that role allows. A worker returns
findings or a patch with evidence, the checks it ran and what it could not
decide. It does not delegate, widen scope, commit, push, land, install or
publish, even when its native CLI could.

A native read-only worker launched with `oms consult --auto --peer-if-needed`
can return one structured question for the preselected peer. The runtime checks
the project's grant and the current Plan task revision, delivers the question,
and returns the answer to the original worker model in a fresh turn. The worker
can also finish immediately. Other workers use their existing reporting channel.

## Escalation

Each Worker asks its parent, which may be the Main Lead directly. Other Leads
escalate to Main; Main asks the user about scope, authority, interface or risk.
Keep work that Main can route within the current authority moving.

## Declared, not enforced

Most of these duties remain prompt and skill contracts. The runtime enforces
parent-only managed dispatch, worker worktree isolation, patch admission,
scopes, leases, landing gates, and—for a Claude Code panel Main—the PreToolUse
Main write guard that refuses `Edit`, `Write`, `MultiEdit` and `NotebookEdit`
calls inside the managed repository and its linked worktrees (unless started
with `OMS_MAIN_WRITE_GUARD=0`). Changes made through Bash and edits from a
Codex or Antigravity Main remain policy-only, not blocked by a guard; treat any
such Main edit without a recorded user instruction as a contract violation to
report.
