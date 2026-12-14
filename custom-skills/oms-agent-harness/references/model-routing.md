# Model routing and capability

Treat model selection as a runtime contract.

Provider transport and model family are different identities. Load
[provider-routing.md](provider-routing.md) when selecting an installed optional
agent, a Grok/GLM route, or a custom adapter.

## Native selection

Use native session defaults unless the user has selected a model or effort.
Check the installed catalog with `oms models`. Treat unobserved capability,
quota and cost as unknown. A transport, account, model, reasoning effort and
permission are separate choices.

For automatic consultation, choose from the checkout grant. Use the existing
session for continuity and a separate model family when independent review
matters. See [consultation](cross-agent-consultation.md). No classification
call or Plan is required.

## Optional panel presets

Panel dispatch uses each role's capability tier and the configured tier order,
ordering candidates by weekly quota left. Readings within the 15-point tie band,
or when either native provider's weekly reading is unknown, go to fewer recent
non-`main` room dispatches (`refs.panel_room_id`, `refs.panel_room`, or
`panel.room_id`), then away from the main. Installed
candidates with recorded weekly usage at 90% or above are skipped when another
is installed; unknown readings remain available,
a sole installed candidate is retained, and all saturated alternatives fail.
Reviewer/verifier/security-auditor/critic routes exclude the linked writer's recorded
model family, or the main's when no writer is linked. Matching retries from one
provider may share a family; links across providers or families are ambiguous. An unknown
linked writer family is unverified; Antigravity main models resolve from
`OMS_MODEL`, `OMS_ANTIGRAVITY_SETTINGS`, or the local Antigravity CLI
`settings.json` (normalizing display names to canonical slugs) and fail closed
when unverified. If no independent family is usable, review remains pending; an owner-pinned
same-family judge is labelled on the result. Routine judges may use the deep-tier
Antigravity route. `--to codex|claude`
without `--model` pins that provider's tier candidate and reasoning effort;
`--account ID` and `--to PROVIDER:account=ID` pin a registered account for
`codex`, `claude`, or `pi` (`antigravity` fails closed with `provider account
isolation is unproved`). Unpinned multi-account selection ranks active
`provider:id` cooldown, decayed error penalty, 10-point weekly-quota buckets,
`spread` running worker counts (`panel_account`), and registry order, with
one-shot same-provider capacity overflow on clean worktrees. Explicit models
remain exact, and other model-selecting transports still require `--model`.
`--routes` shows tiers and chosen candidates; owner detection follows
`OMS_AGENT`, Claude markers, Codex markers, then Codex. Usage comes from existing
board readings without invoking a provider CLI.

For panel writes, a free Pi route without weekly quota is overflow after native
providers. Ordinary role dispatches omit `--to` and `--model`; use explicit
routes only for a required provider. Inspect `oms panel --providers --json` for
an explicitly selected additional CLI, then dispatch with `--to PROVIDER`,
an exact `--model` when supported and optional `--reasoning-effort`.
Profile-controlled CLIs omit `--model`; explicit routes omit `--workload`.
Discovery neither authorizes calls nor proves live session messaging.
`--workload light|routine|deep|frontier` overrides one role tier: routine for a
bounded reversible choice, deep by default for debate, frontier only for
security-auditor or an explicit workload choice. Use high effort for trust-boundary
or unclear-failure work and low for mechanical edits, within the model's scale.

Explicit routes retain exact pins. A reviewed Plan uses its frozen assignment.
A capacity fallback needs authorization. Never reroute to bypass a permission
or billing restriction. A modified write worktree requires reconciliation.

A native session may work directly. Use [profiles](roles.md) when a task
benefits from a preset. For explicit campaigns see
[the automation contract](autonomy-loop.md). These choices do not set a
native CLI's subagent defaults.
