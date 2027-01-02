# OMS for AI clients (`oms mcp` and CLI)

OMS can be used by any MCP-compatible AI client (Claude Code, Codex CLI, AGY, Cursor, Zed, OpenCode, or scripts) without Pi. All policy — billing guards, routing, worktree isolation, sandboxing, secret redaction, memory rules, and schedule rules — stays in `oms-core`.

## Connect via MCP

Configure your client to launch `oms mcp` over stdio:

```json
{
  "mcpServers": {
    "oms": {
      "command": "oms",
      "args": ["mcp"]
    }
  }
}
```

`oms mcp` automatically infers the default `program` and `label` for `oms_board` from the MCP `initialize` `clientInfo.name` (`claude`, `codex`, `agy`, `pi`, or `cli`). Run `oms doctor` to check read-only whether `claude`, `codex`, and `agy` are configured with `oms mcp`.

## MCP tools

Seven flat tools cover OMS capabilities. Text outputs are redacted and bounded to 24 KiB per page.

| Tool | Actions / `about` | Purpose |
| --- | --- | --- |
| `oms_agents` | `ask`, `delegate`, `review`, `verify`, `job`, `result`, `steer`, `cancel`, `list` | Run or inspect supervised workers (`of` for independent verify, `write` for isolated worktrees) and tracked commands (`sandbox`, `failure_cause`). |
| `oms_team` | `independent`, `batch`, `result`, `cancel` | Compare 2–5 independent accounts or run 2–12 parallel scoped write parts with optional sandboxed integration checks. |
| `oms_status` | `providers`, `models`, `routes`, `usage`, `projects`, `machines`, `jobs`, `fit` | Inspect accounts, catalogs, dry-run routing, usage, project overview, registered machines, Slurm jobs, and compute fit. |
| `oms_memory` | `recall`, `save`, `forget` | Recall, save (`inferred` only), or retire cross-session project notes. |
| `oms_changes` | `list`, `show`, `recheck` | Read-only inspection of checkpoints/patches and isolated offline rechecks. |
| `oms_schedule` | `list`, `add`, `cancel` | List, cancel, or schedule one-shot read-only agent runs. |
| `oms_board` | `read`, `post`, `claim`, `release` | Shared project board across Pi, Claude Code, Codex, Antigravity, CLI and `oms web`: live runs/shells, untrusted notes (30 min TTL), and advisory file claims with conflict detection. |

## Safety invariants

Non-interactive AI callers cannot bypass core guards:

- **Billing**: `oms mcp` never consents to metered/paid accounts (`paid: None`).
- **Patches**: `oms_changes` and `oms changes` never apply files to your checkout.
- **Memory**: Only `inferred` notes in `project`, `task`, or `experiment` scope are accepted; `forget` retires (`obsolete`) instead of deleting; secrets and user-backed replacements are refused.
- **Schedules**: Only one-shot read-only agent tasks are accepted; recurring schedules and reminders require interactive approval in Pi.
- **Steering**: Live steering (`oms_agents` `action: "steer"`) only works for runs owned by the same long-lived `oms mcp` process.
- **Worker isolation**: Supervised workers (`oms_agents` / `oms run`) intentionally keep user MCP configs disabled so provider sandboxes enforce read-only and worktree boundaries; interactive shells connect via `oms mcp`.

## AI-callable CLI parity

Use `--json` for structured output:

```bash
oms --json run --action verify --of <RUN_ID> "Verify the patch"
oms --json team independent "Compare two approaches"
oms --json team batch --spec parts.json --verify "cargo test"
oms --json team show <GROUP_ID>
oms --json memory save "Builds with cargo --locked"
oms --json memory recall "cargo locked"
oms --json memory forget <NOTE_ID>
oms --json job -- "cargo test"
oms --json changes list
oms --json changes show <ID>
oms schedule add --task "Re-check after build" --in-minutes 60
oms schedule show <SCHEDULE_ID>
oms --json board show
oms --json board post --to claude "Switching to API tests"
oms --json board claim --as codex src/main.rs
oms --json board release --all
```
