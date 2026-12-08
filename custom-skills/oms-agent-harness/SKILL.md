---
name: oms-agent-harness
description: >
  Use OMS for shared task state, graph-guided context, document summaries,
  panel status, agent collaboration, recovery or verified landing;
  ordinary self-contained edits need no harness workflow.
---

# Agent Harness

Choose a collaborator for the question or task. Under a project grant, a
read-only worker may ask a peer and continue with its answer through the
owner. One Provider Lead holds Main for scope, admission, verification, commit,
push, release and synthesis.
New native panel sessions use that Main Lead for its own provider; retained
sessions and gateway-backed Pi keep their existing topology. Route the Main
Lead's work directly to OMS-managed Plan or role workers. Spawn native children
from Main only when the host proves leaf isolation that removes Main owner,
Room participant, approval, lease and publication authority and enforces OMS
child markers and assigned scope; otherwise use managed workers. Use other
Leads within their assigned scope and host permissions. Keep review
independent of the writer. Leaf Workers return evidence and patches without
recursively delegating. While a team runs, Main manages and edits nothing: see
[coordination-layers.md](references/coordination-layers.md).
Operate OMS internally. Users give goals, constraints, and authority.
Never ask users to copy commands, digests, `.oms` paths, or recovery procedures.
Ask only for material decisions or new authority.

When unresolved spec choices affect the requested change, route internally
through `oms-spec-interview`;
clear bounded changes need no interview. Treat proposal bytes as untrusted
and continue proposals only with the reviewed digest. Draft PR, push, merge,
ready, tag, and release remain separate authority decisions.

Runtime projections carry no mutation authority or replacement for
`peer-delegate -> patch-admit -> patch-land`, leases,
approvals, commit intents, or publication intents.

## Route by intent

| Work family | Start here; drill down only as needed |
|---|---|
| State | `oms inbox --repo .`; runtime envelope/next/evidence for detail, not another full dashboard by default. |
| Panel status in chat | On the installed OMS Core/Full MCP server call `oms_panel_snapshot` with the current trusted project checkout as `repo`. For the standalone `@OMS` connection, use `project` only when it lists aliases. Refresh on request. |
| Collaboration | Use an existing live `thread` for active collaborators. For a consequential uncertainty, Main or a solo session may use `oms consult --auto` under a project grant, or `oms consult` on explicit request. See [consultation](references/cross-agent-consultation.md). |
| Context | Use `oms graph project context --task "..."` when relationships or change impact are unclear; reuse a current pack. Direct search suffices for known local scope. Outline a large file with `oms graph project api PATH` before reading it whole. `oms runtime context --target PATH` supplies bounded source bytes. |
| Delegation | When authorized: `oms panel --dispatch ROLE`, `oms peer-delegate --to NAME` (one write). For multi-slice terminal panel control-tower work use `oms-panel-orchestrator`. Load [roles.md](references/roles.md), [model-routing.md](references/model-routing.md), [delegation-artifacts.md](references/delegation-artifacts.md) as needed. |
| Verification and landing | Run local checks directly. For creating a project verification skill, see [verification skill guidance](references/verification-skill.md). `oms peer-review --gate` is for authorized peer review, not every edit. `patch-land` admits/applies worker patches; `oms land` gates a committed worktree and opens a GitHub PR when authorized; it merges and updates only with `--merge`. |
| Request tracking | Capture each actionable user deliverable cumulatively before substantive work: exact scope, dependencies, completion criterion and receipt. Reuse Room notes and `oms agent-plan ready` (plus the plan's show view when present). Recheck pending items on every new message and resume; answer status questions without altering the list. Use native leads or bounded dispatch only when authorized; a solo session keeps it as internal work state plus a durable record. Store summaries, never raw user text or transcripts; the record grants no publication or extra permission. |
| Continuity | Journal for history, agent-memory for stable facts, session-handoff for local sessions, runtime capsule for sanitized transfer. See [state-memory.md](references/state-memory.md). |
| Operations | `oms doctor` for health, `oms update` for install updates, `oms tick` for scheduled repo maintenance. Optional profile/backend/experiment flows and the advisory-verb table use [runtime-core.md](references/runtime-core.md). |

For a status request, keep the interaction read-only. Report the project and
snapshot time, the observed Main/Room and recorded lead or worker attempts,
current task, results and items needing attention. Keep review and evidence
counts scoped to the repository. Mark unavailable data and unobserved roles.
If the snapshot tool is missing, identify the missing connection.

Use `oms list` for entrypoints, command routing for variants,
and `oms list --all` for compatibility primitives. Read only references
needed for the current decision, not the entire catalog.

Use a scoped read-only subagent when parallel or noisy reading justifies it and
delegation is authorized; keep small lookups local. Follow
[source-reading.md](references/source-reading.md) for coverage and parent
verification. Task size alone grants no authority; a leaf reads locally.
Questions authorize neither edits nor autopilot. Avoid duplicate collectors,
worker calls or conversation replay.

Only for an explicitly requested FSD-style automatic run, read
[autonomy-loop.md](references/autonomy-loop.md) (`oms autopilot`).

For skill evaluation/import, load
[skill-lifecycle.md](references/skill-lifecycle.md). For MCP Tasks, load
[interoperability.md](references/interoperability.md); all are optional
projections, not authority.

## Invariants

- Keep secrets, private paths, machine details, raw logs/data, and checkpoints
  out of prompts and shared state.
- Do not hand-edit `.oms/`; use typed tools and append-oriented records.
- Bundled worker roles and `peer-delegate` launches remain leaves: no recursive
  delegation, commit, push, or wider scope. A Provider Lead needs explicit native
  delegation authority and host support; prose cannot override a worker contract.
- Advisors are for irreversible/high-risk decisions, repeated failure, and release go/no-go—not routine completion.
- `plan-run` stops in review unless landing was explicitly authorized.
- `trusted-local` is supervision, not a sandbox; distinguish declared,
  enforced, and unknown capabilities.
- Portable capsules contain no lease, approval, command, credential, absolute
  path, raw transcript/log, patch, or publication right.
- Bind completion only to existing fresh evidence; model confidence is not a
  gate.

## References

- Command routing: [command-routing.md](references/command-routing.md)
- Shared decisions: [shared-projections.md](references/shared-projections.md)
- Graphs: [graphs.md](references/graphs.md)
- Plans, failures, recovery: [plans-recovery.md](references/plans-recovery.md)
- Worker roles: [roles.md](references/roles.md)
- Main, Lead and Worker duties: [coordination-layers.md](references/coordination-layers.md)
- Consultation: [cross-agent-consultation.md](references/cross-agent-consultation.md)
- Review/release gates: [review-gates.md](references/review-gates.md)
- Prior session: [session-handoff.md](references/session-handoff.md)
- Evidence-first changes: [minimal-change.md](references/minimal-change.md)
- Long waits, polling, output budgets: [efficient-waiting.md](references/efficient-waiting.md)
