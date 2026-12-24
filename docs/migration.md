# Updating OMS

## From the `oms-v2` command

Run `scripts/install.sh --pi` from `main`. The command is now `oms`;
`oms-v2` remains a compatibility link. The installer stops for an unrelated
command (including V1), a foreign Pi package at the destination or two
distinct stores. Back up both and resolve any conflict rather than merging
histories. No provider login, Pi session or project is copied or deleted.

Fresh installs use `~/.config/oms/config.toml`, `~/.local/state/oms/` and
`~/.local/share/oms/pi` (or the corresponding absolute XDG roots). Upgrades
link the new names to existing files and directories, retaining the original
absolute paths for worktrees, locks, schedule timers and Pi registration.
The tmux socket and remote `.oms-v2` directories also stay in place.
Keep `.oms-v2.toml` until every client is updated: new clients combine its
denials with `.oms.toml` at each level, while old ones only read the old name.

To roll back an upgrade, let jobs finish, uninstall from this checkout, then
reinstall the previous revision with `--pi` and restart Pi. The installer
keeps configuration and state; an old binary does not see files created
only in the new locations. Do not run two stores side by side.

## From V1

`main` contains V2 only; the tag `archive/oms-v1-before-v2` keeps V1. Updating an old
checkout replaces its sources, not the installed command: preserve local work, retire
the V1 command, then follow the [quick start](../README.md#quick-start). V2 has no
`oms mcp-server` or `oms dashboard`: also remove the `oms-panel` MCP server and the
`oh-my-setting` plugins that V1 registered with Claude Code (`claude mcp remove
oms-panel`, for your user and each project; `claude plugin uninstall
oms-panel@oh-my-setting`) and Codex (`~/.codex/config.toml`), or they fail at every start.
OMS does not import the old project journals.

## Existing goals and schedules

A goal set before 2026-12-20 cannot be read any more: end it in the Agent Hub
and set it again. An older check without a workspace snapshot tied to its goal
cannot prove completion; ask Pi to run it again.

After an upgrade, let running work finish and reload Pi in each open session.
Older extensions can treat a stale quota timer like a manual resume. New timers
identify the goal and turn; a core that cannot check them refuses the request.
Check the goal in the Agent Hub before resuming.

Update the Pi adapter and core together. Automatic checks now send `goal_check`
with `job.start`; older cores reject that field rather than running the check
without its turn guard. A changed or previously redacted shell prefix cannot
start an automatic check. Review your settings before approving a new goal.
If a goal shows a reserved check with a missing result, inspect its run ID
and workspace first. A missing record does not mean it is safe to run again.
For an immediate one-shot, older cores reject `in_minutes: 0`. Agent and
recurring schedules now require a fresh preview from the same client before
creation. Already saved schedules keep their IDs and approval. If a reply was
lost, inspect **Schedules** before requesting a new run. Never reuse a preview
across an upgrade.

You can still inspect an older checked batch. If its record lacks the original
HEAD or the commit that passed integration checks, the updated core won't apply
it as a group. Review the individual patches and check the combination again.
Unchecked batches keep the normal file conflict checks.

Pending reminders now wait for their originating session rather than going to
another conversation in the same directory. Resume the saved session there or
look in the Agent Hub's schedules tab. Older cores still use the old delivery
rules; let their work finish and reload Pi before relying on session isolation.

## Projects compared

Ideas were compared with Pi 1.10.0 (b09d978d), oh-my-pi 19.7.0 (7f7ede0c),
senpi (78fe9575) and pi-subagents 0.90.0 (b6a9b33c), all MIT, and with
oh-my-openagent 5.1.138 (70763cc0), whose SUL-1.0 licence allows no reuse here.
No code was copied from any of them.
