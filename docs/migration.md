# From V1 to V2

V2 does not read, import or change V1. Nothing needs migrating.

| | V1 | V2 |
|---|---|---|
| Branch | `main` | `v2` |
| Command | `oms` | `oms-v2` |
| Settings | V1 paths | `~/.config/oms-v2/` |
| Run records | `.oms/` in each project | `~/.local/state/oms-v2/` |
| Extension | – | `~/.local/share/oms-v2/pi` |

The tag `archive/oms-v1-before-v2` marks the V1 commit V2 started from,
`bd2a12c17` (version 0.8.6). It is a bookmark, not a final V1 release.

To go back, run `scripts/install.sh --uninstall`; V1 keeps working throughout.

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
| Agent memory, journal, handoff, project graph | removed |
| Hooks, skills and templates for three harnesses | removed |
| Landing, CI waiting, self-update | removed: use Git, `gh` and Pi |
| HPC and GPU queue helpers | deferred |

Ideas were compared with Pi 1.10.0 (b09d978d), oh-my-pi 19.7.0 (7f7ede0c),
senpi (78fe9575) and pi-subagents 0.90.0 (b6a9b33c), all MIT, and with
oh-my-openagent 5.1.138 (70763cc0), whose SUL-1.0 licence allows no reuse here.
No code was copied from any of them.

## Size

V1 counted at the tag, V2 at its first complete version; code lines by `tokei`.

| | V1 | V2 |
|---|---|---|
| Tracked files | 1,144 | 61 |
| Code lines, all languages | 754,870 | 7,515 |
| Crates | 52 | 2 |
| External packages in `Cargo.lock` | 113 | 61 |
| Direct external dependencies | 21 | 7 |
