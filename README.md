# OMS V2

Lets one coding agent use others: Codex, Claude Code, Antigravity, Kiro and Pi
run as supervised workers on the subscriptions you already have. A small Rust
core does the work; a thin extension shows it in the [Pi](https://pi.dev)
coding agent.

V2 is an independent rewrite on the `v2` branch. V1 stays on `main`, and both
can be installed side by side ([migration](docs/migration.md)).

## Install

Needs Rust (the version in `rust-toolchain.toml`), Git, and any of the
`codex`, `claude`, `agy`, `kiro-cli` and `pi` commands, already logged in.
Pi also needs Node (the version in `.node-version`).

```bash
git clone -b v2 https://github.com/eightmm/oh-my-setting && cd oh-my-setting
scripts/install.sh --pi        # drop --pi to use only the command line
oms-v2 doctor [--deep]         # versions, tools, logins and limits; calls no model
oms-v2                         # opens Pi with OMS in it
```

With tmux installed, Pi and its agents go on when the terminal closes. `Ctrl-b d`
leaves them yourself; a reboot still ends them. `tmux = false` in the
[settings](docs/providers.md#settings) turns this off.

### From your other devices

Projects, logins and agents stay on the machine where OMS runs. From a laptop or a phone
log in there with `ssh`; they need nothing of OMS.

```bash
oms-v2                  # in the project: the session that is open there, or a new one
oms-v2 sessions         # all that are open, the last used first
oms-v2 projects         # what runs, waits or failed in each project, and what waits for you
oms-v2 status --usage --by model  # ended runs and plan readings over the last week
oms-v2 --session NAME   # one of them, from any directory
oms-v2 --view           # only look; also with --session
oms-v2 --takeover       # detach the other terminals from it
oms-v2 --new            # another session beside it
```

Several terminals can show one session at once, also from inside another tmux. There is
one Pi behind them, and OMS starts a second one in a directory only when you say `--new`.
Its window has the size of the terminal you typed in last; with tmux 3.0, as in Ubuntu
20.04, that of the smallest one, a viewer's included. A Git worktree has one session:
`oms-v2` in any of its subdirectories joins it. Another worktree, a submodule or a
directory outside Git has its own, and so does each account you open with
`oms-v2 cli ACCOUNT`. The sessions run on a tmux server of OMS's own (`-L oms-v2`), so the
options OMS sets stay away from your tmux; a plain `tmux ls` does not list them, but
`oms-v2 sessions` or `tmux -L oms-v2 ls` does.

`scripts/install.sh --uninstall` removes the command and the extension.

### Optional Pi packages

Two packages that were tried with this version can be installed, each at one exact
version, with Pi's own `pi install`:

```bash
scripts/install.sh --with lsp      # language servers; add --pi on a first install
scripts/install.sh --with mobile   # Pi on the phone and voice, for a machine with one user
scripts/install.sh --without lsp   # remove one again
```

Alone, `--with` and `--without` only handle packages and never rebuild. A package you
installed yourself, in any version, is left as it is and said so; `--without` and
`--uninstall` remove only what this script added and recorded in
`~/.local/state/oms-v2/packages`, and only while the entry in Pi's settings is still
the same. A package that Pi cannot load is removed again, or goes back to the version
before, and the others go on. Each needs a network and npm; a run that was interrupted
can be repeated or taken back with `--without`. `mobile` does nothing until you use it:
`/remote` opens a local port and starts `tailscale serve`, then and in every later
session; before you remove the package, run `/remote off` and end the serve yourself
(`tailscale serve status` shows it). `/dictate` and `/voice` use your ChatGPT login or
`OPENAI_API_KEY`. `oms-v2 doctor` lists them
and the other tools that OMS can use (`gh`, `tailscale`, `ssh`, `tmux`, Slurm, language
servers); a missing one is not an error. Others that were looked at are in
[extensions](docs/extensions.md).

## In Pi

Ask in plain words; the agent finds and uses the right tool itself:

- "Have another model review this", "check this claim with Codex in the background".
- "How is everything going?": repository, checks and pull request, agents, limits and context use.
- "Push this and fix it if CI fails", "handle the review remarks when they come": it waits in
  the background and goes on when there is something to do. Needs [`gh`](https://cli.github.com), logged in.
- "Undo what you just did", "take out only Claude's patch": that change goes, and
  everything done since stays.
- "Run the benchmark on the lab server", "submit this with 2 GPUs where I need not wait long",
  "how is my job?": on [computers you registered](docs/machines.md), within limits you set.
- "Where were we?": goal, agents, files, checks, benchmarks and what waits, without a model call.
- "How do I test this project?": the checks its instructions, CI, scripts and manifests
  define, by kind, with each one's last result, whether the files changed since, and for a
  failure its likely cause: the code, the machine, the network, a flaky test or the commit.
- "Remember that this project uses uv", "forget that": a short note for later sessions of this
  project, this machine or every project. It asks you first for a preference or decision, for a
  note beyond this project and before deleting one; the code wins over a note.
- "Continue in a new session", "continue with another model": it writes a short
  brief and takes its running agents along. What it only proposed waits for your yes
  there too. `/resume` goes back.
"- "Fix it until the tests pass", "keep at it until CI is green": Pi sets itself a goal, tells you, shows it in the HUD and works on it
  turn after turn. It needs something to check it by. After each turn OMS
  checks it, by a command's exit code (you approve the command first), the checks of
  your commit on GitHub, or criteria each verified by a run of the command you approved
  for it, and goes on
  with a message you see. A criterion the model only claims does not count as done. It stops at its limits (20 turns unless you say otherwise, at most 50; a
  time, tokens, how many agents at once), after 3 turns without a tool call, or when the
  check keeps failing the same way, and then says what is left. Escape pauses it; `g`
  pauses or resumes it and `e` ends it in the Agent Hub; "drop the goal" clears it. What
  you paused or what has ended, Pi replaces only when you ask in a new message. It
  survives `/reload` and a handoff. A new session in the same directory points you to
  `/resume` if another session has a recently active goal. It does not take that goal over.
- "Go on when the usage limit resets": a goal paused by a usage limit, and an agent run
  that meets one, even when it is asked for, resume at its reset (`waiting for reset 14:05`) if that is known and
  within 24 hours, and are routed and billed anew. A billing error ends the goal instead.

Long builds and tests can run in the background: Pi's own `bash` gets a parameter
for it. They stop when Pi quits, so a training of days belongs in a process of its
own or [on the cluster](docs/machines.md#slurm). If another extension replaces `bash` later than at the start, for example
a sandbox with a command of its own, it must be loaded before OMS, or OMS's `bash`
stays in use outside the sandbox. `bash = false` in the [settings](docs/providers.md#settings)
leaves Pi's `bash` alone ([details](docs/architecture.md#a-background-command)).

The model decides when help is worth it; nothing is planned, reviewed or
delegated automatically.

What you need to know stays in view: uncommitted work, the checks of your commit, what is **left** of each
plan, running agents and whatever waits for you. With `oms-v2` in tmux `auto` shows
it in a pane that follows the shape of the window: beside Pi in a wide one (from 140
columns), above it, as high as its content, in a tall one (from 80 by 50). A smaller window gets one to four
lines above the input. Drag the pane's border for another size, which it then keeps, or close it like any
tmux pane; Pi goes on. `/oms hud height auto` makes it follow its content again, `/oms hud height 12`
keeps 12 rows; `[hud]` in the [settings](docs/providers.md#settings) sets either for every session.
`/oms hud MODE` gives a dragged pane back the height of its content, or the one you set.
To drag, OMS turns on tmux's mouse mode for Pi's session in its own server while the HUD is on, and
gives the session its own setting back after `/oms hud off` and when Pi ends (`mouse = false` leaves
tmux's setting alone); with mouse mode most terminals select text with Shift held while you drag.

| | |
|---|---|
| `/oms`, `alt+a` | Agent Hub: every recent run, reports, live transcripts, diffs; apply, judge or cancel |
| `/oms quota`, `/oms models`, `/oms doctor` | limits, models (the newest of each family; `/oms models all` lists every one), login and probe details |
| `/oms use codex-work` | use another of your accounts for that provider; `/oms use codex` goes back |
| `/oms paid`, `/oms paid off` | which paid accounts you agreed to for this session; withdraw that |
| `/oms hud MODE` | what stays in view: `auto` (default), `compact`, `minimal`, `sidebar`, `off` |
| `/oms hud height auto`, `/oms hud height N` | the pane above Pi follows its content again, or keeps N rows |
| `/oms advisor smart` | another model reviews larger code changes after a turn; also `off` (default), `manual`, `always`, and `now` |

## On the command line

```bash
oms-v2 run "Is this locking scheme sound?"          # ask
oms-v2 run --action review "Check the retry logic"  # gets the uncommitted diff
oms-v2 run --action review --base main "Ready to merge?"  # all changes since main
oms-v2 run --action review --base main...FETCH_HEAD "Ready?"  # a fetched pull request, without main's later work
oms-v2 run --action delegate --write --provider codex "Port foo.py to Rust"
oms-v2 run --action delegate --write --verify "cargo test" "Fix the parser"  # in the OMS sandbox
oms-v2 run --dry-run --action review x              # who would run, and why
oms-v2 cli codex-work login                         # a provider's own CLI, as one of your accounts
oms-v2 agents | watch | result ID [--patch] | cancel ID
oms-v2 status --usage --days 30 --by login           # group by provider, login, model or action
oms-v2 ci                                           # waits for GitHub's checks of this commit
oms-v2 ci --now [--pr N|URL]                        # how it stands now: checks, failed logs, open threads
oms-v2 on lab [--submit] -- make bench              # on another computer of yours, on the code as it is here
oms-v2 machines [NAME] | attach ID                  # those computers; what was started there
oms-v2 storage | cleanup [--yes]                    # the copies of the code there; which may go
oms-v2 bench NAME --metric M -- make bench          # records M with the code, compares it with earlier runs
```

A write run works in a disposable copy and returns a patch. Nothing is applied
for you. A review is handed `git status --short` and the diff, cut after 60 kB with
every changed file still named. Files that look like secrets (`.env`, keys) are named
but left out.

## Costs

Only subscription logins are used, [several per provider](docs/providers.md#several-accounts)
if you like. API keys in your environment never reach a worker, and a metered or
unknown billing source is refused, unless you set up a key as an account of its
own, name it and say yes to the run. A run stops near the
end of the plan if the account could pay beyond it. That is a safety margin, not
a guarantee: [Providers](docs/providers.md) says what each CLI allows, and how to
be stricter.

More: [other computers](docs/machines.md) · [architecture](docs/architecture.md) · [evaluation](docs/evaluation.md) · [development](docs/development.md)
