# Updating OMS

## The one name

The command, its folders, its tmux server and its folder on other machines are all named
`oms`. Until 2026-12-29 most of them were named `oms-v2`. `scripts/install.sh` moves an older
installation once, while Pi, workers and tmux go on; `--dry-run` shows what it would move. Two
separate stores are an error, never merged. Links stay at the old paths for what still runs.
Reload each open Pi. Once each was also closed and opened again, take the links away:

```bash
scripts/rename.sh --clean   # names what still uses the old paths, or corrects the records
```

Three things you rename yourself:

- `.oms-v2.toml` in a project becomes `.oms.toml`. The old file **no longer counts**, so its
  denials do not hold until you do.
- `ROOT/.oms-v2` on each machine and cluster: `mv .oms-v2 .oms && ln -s .oms .oms-v2` there. The
  link keeps running jobs right; remove it once they ended.
- Where Tailscale Serve leads to `…/oms-v2/web/serve.sock`, it goes on through the link.
  `--clean` prints the one command that names the new path, as it needs `sudo`.

## From the command before Rust

The tag `archive/oms-v1-before-v2` keeps the version of shell scripts. Updating its checkout
replaces the sources, not the installed command: keep your work, remove that command, then
follow the [quick start](../README.md#quick-start). There is no `oms mcp-server` or
`oms dashboard`: remove the `oms-panel` MCP server and the `oh-my-setting` plugins that it
registered with Claude Code (`claude mcp remove oms-panel`, for your user and each project;
`claude plugin uninstall oms-panel@oh-my-setting`) and Codex (`~/.codex/config.toml`), or they
fail at every start. `AGENTS.md` and `CLAUDE.md` of a project may still hold its block between
`<!-- oh-my-setting:…:begin -->` and `end`, which names files that are gone; take it out. OMS
does not import the old project journals.

## Existing goals and schedules

A goal set before 2026-12-20 cannot be read any more: end it in the Agent Hub
and set it again. An older check without a workspace snapshot tied to its goal
cannot prove completion; ask Pi to run it again.

On Linux, interactive Pi sessions with this adapter watch their installed `revision` file.
When the installer retires the old bundle after successful registration, an idle session
reloads through Pi's command API. Busy sessions defer while work, a dialog, queued input
or a draft remains; they check for a minute, then at the next settled turn. If `/new`
reuses the old extension before it can reload, it checks again in the new session.
No keystrokes are injected. Sessions predating this support, noninteractive sessions, source checkouts
and systems without file watches still need `/reload` when idle or a normal restart.
This reloads Pi resources, not the running Pi executable.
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
