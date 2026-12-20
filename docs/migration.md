# From V1 to V2

New clones use `main`, which now contains V2 only. The former `main` tip
is preserved at `archive/oms-v1-before-v2`. A fast-forward of an old V1
`main` checkout replaces the tracked V1 sources, not the installed command.
Preserve local work first or use a fresh clone. If you already have a clean
V2 checkout on `v2`, fetch `origin` and switch to `main` before updating.
Follow the [quick start](../README.md#quick-start) to install V2. V2 does not
import or overwrite V1 settings or run history.

When updating V2, an active goal can keep its notes and limits, but an older
check without a workspace snapshot tied to that goal cannot prove completion.
Ask Pi to run those checks again. If an older CI goal has no starting commit,
OMS pauses it instead of spending turns on an unverifiable result. Set a new
CI goal before the next change. A goal that already ended stays in its history.

After an upgrade, let running work finish and reload Pi in each open session.
Older extensions can treat a stale quota timer like a manual resume. New timers
identify the goal and turn; a core that cannot check them refuses the request.
Check the goal in the Agent Hub before resuming. No state conversion is needed.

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

| | V1 | V2 |
|---|---|---|
| Source | `archive/oms-v1-before-v2` (tag) | `main` (default branch) |
| Command | `oms` | `oms-v2` |
| Settings | V1 paths | `~/.config/oms-v2/` |
| Run records | `.oms/` in each project | `~/.local/state/oms-v2/` |
| Extension | – | `~/.local/share/oms-v2/pi` |

The tag `archive/oms-v1-before-v2` marks the V1 commit V2 started from,
`bd2a12c17` (version 0.8.6). It is a bookmark, not a final V1 release.

If you kept V1 installed, `oms` still runs it. To remove V2, run
`scripts/install.sh --uninstall` from the V2 checkout.

## What became of V1's features

| V1 | V2 |
|---|---|
| Peer calls, delegation, review | kept, rewritten: `run` with four actions |
| Process supervision, orphan recovery | kept, rewritten smaller |
| Isolated worktrees, patches | kept: write runs return a patch |
| Secret scrubber | kept, reduced to key shapes |
| Quota readers, provider discovery | kept, rewritten on official commands |
| Terminal panel, HUD, desktop apps | Pi's TUI and the Agent Hub |
| Sessions, compaction, model choice, login UI | Pi |
| Codex gateway for other harnesses | Pi's native `openai-codex` login |
| Plans, campaigns, autopilot, councils, leases | removed: the model decides |
| Agent memory and handoff | project, machine and user notes; handoff briefs in Pi |
| Journal, project graph, hooks and templates for three harnesses | removed |
| Landing, CI waiting, self-update | `oms-v2 ci` follows checks; use Git and `gh` to merge, and the [installer](../README.md#update-or-uninstall) to update |
| HPC and GPU queue helpers | [remote commands, Slurm jobs and benchmarks](machines.md#slurm) |

Ideas were compared with Pi 1.10.0 (b09d978d), oh-my-pi 19.7.0 (7f7ede0c),
senpi (78fe9575) and pi-subagents 0.90.0 (b6a9b33c), all MIT, and with
oh-my-openagent 5.1.138 (70763cc0), whose SUL-1.0 licence allows no reuse here.
No code was copied from any of them.

## Size

V1 counted at the tag, V2 at its first complete version; code lines by `tokei`.

| | V1 | V2 |
|---|---|---|
| Tracked files | 1,144 | 62 |
| Code lines, all languages | 754,870 | 8,025 |
| Crates | 52 | 2 |
| External packages in `Cargo.lock` | 113 | 61 |
| Direct external dependencies | 21 | 7 |
