# Using OMS

[Quick start](../README.md#quick-start) · [Sessions](#from-your-other-devices) · [Packages](#optional-pi-packages) · [Pi](#in-pi) · [CLI](#on-the-command-line) · [Costs](#costs)

## Update or uninstall

Read [updating](migration.md) before you update an older checkout.

From a clean checkout on `main`, run `git pull --ff-only` and then `scripts/install.sh --pi`
(omit `--pi` for CLI-only use). Once running agents finish, use `/reload` in an
open Pi session. `scripts/install.sh --uninstall` removes OMS but keeps your
settings and run records.

### Status lines of the other CLIs

Installing also gives Codex, Claude Code and agy a status line, if you use them and have set
none: model, context used, what is left of the plan and when it resets, branch, changed lines
and project. A narrow terminal leaves out the last ones first, and a value the CLI does not
give is left out.

```text
Opus 5.6 high · context 12% used · 5h 80% left (2h) · week 67% left (3d) · main +12 -3 · my-project
```

Codex shows items of its own for this. Claude Code and agy run `oms statusline`, which reads
what they hand it and local Git, no network and no login. agy keeps its own line above it, which has the
model. A status line of your own stays as it is. To go without, delete `statusLine` from the
settings (`status_line` in Codex's `config.toml`); an update does not bring it back.
`scripts/install.sh --uninstall` removes only what OMS put in. When the session details
already fill the line, OMS skips the Git scan entirely.

### Background requests

In an existing Claude Code settings directory, installation also sets
`"promptSuggestionEnabled": false` **only if absent**. This skips the [extra request for a
suggested next prompt](https://code.claude.com/docs/en/costs#background-token-usage).
Set it to `true` to keep suggestions. Changing or removing this field survives upgrades;
uninstall removes only an unchanged OMS default, independently of the status line.
Use `scripts/install.sh --dry-run` to preview. No model, cache lifetime, login or billing
settings are changed. There is no equivalent change to Codex, agy or Kiro.

Pi keeps its own cache policy for the main session. Sessionless Pi workers decline
background cache refresh requests; normal model calls can still reuse cached input.
For corrections, send the latest worker ID and just the change, not the previous report.
A fresh check of current files still needs current evidence.

## From your other devices

With tmux installed, Pi and its agents keep running when you close the terminal.
Detach with `Ctrl-b d`, then reconnect over SSH from a laptop or phone and run
`oms` in the same project. Only the host needs OMS. A reboot ends the session.
Set `tmux = false` in [settings](providers.md#settings) to disable this behavior.

```bash
oms                  # in the project: the session that is open there, or a new one
oms sessions         # all that are open, the last used first
oms projects         # what runs, waits or failed in each project, and what waits for you
oms projects --with ../api  # per-checkout Git changes and actions; repeat for up to seven others
oms projects list    # every project with its id, also those at rest; --unused 30, --all
oms status --usage --by model  # ended runs and plan readings over the last week
oms --session NAME   # one of them, from any directory
oms --view           # only look; also with --session
oms --takeover       # detach the other terminals from it
oms --new            # another session beside it
```

A project keeps its id and its runs when you move its directory and say where it is now:

```bash
oms projects relink api ~/work/api   # an id, a path or a name, then the new directory
oms projects name p3f9a1c7e "API"    # without a name: the directory's again
oms projects pin API                 # first in the list; unpin
oms projects archive API             # out of the list, nothing is deleted; unarchive
```

From a laptop, an entry in its `~/.ssh/config` makes that one command. `desk` stands for the
workstation's name in your Tailscale network, or any address it has; WSL, macOS and the
OpenSSH of Windows read the same file, and an SSH app on the phone takes the same three values:

```
Host desk
  HostName desk.example.ts.net
  User me
```

```bash
ssh -t desk 'bash -lc "oms sessions"'
ssh -t desk 'bash -lc "oms --session NAME"'
```

Several terminals can show one session at once, also from inside another tmux. There is
one Pi behind them, and OMS starts a second one in a directory only when you say `--new`.
Its window has the size of the terminal you typed in last; with tmux 3.0, as in Ubuntu
20.04, that of the smallest one, a viewer's included. A Git worktree has one session:
`oms` in any of its subdirectories joins it. Another worktree, a submodule or a
directory outside Git has its own, and so does each account you open with
`oms cli ACCOUNT`. The sessions run on a tmux server of OMS's own (`-L oms`), so the
options OMS sets stay away from your tmux; a plain `tmux ls` does not list them, but
`oms sessions` or `tmux -L oms ls` does.

To read your Pi sessions and look on from a browser or a phone, and to write to them, stop runs
and decide on patches there if you allow it, there is [`oms web`](web.md).

## Optional Pi packages

These optional packages use Pi's own `pi install`, each at a pinned version:

```bash
scripts/install.sh --with charts   # Unicode charts in the main Pi terminal
scripts/install.sh --with lsp      # language servers; add --pi on a first install
scripts/install.sh --with mobile   # Pi on the phone and voice, for a machine with one user
scripts/install.sh --without lsp   # remove one again
```

Alone, `--with` and `--without` only handle packages and never rebuild. A package you
installed yourself, in any version, is left as it is and said so; `--without` and
`--uninstall` remove only what this script added and recorded in
`~/.local/state/oms/packages`, and only while the entry in Pi's settings is still
the same. A package that Pi cannot load is removed again, or goes back to the version
before, and the others go on. Each needs a network and npm; a run that was interrupted
can be repeated or taken back with `--without`. `mobile` does nothing until you use it:
`/remote` opens a local port and starts `tailscale serve`, then and in every later
session; before you remove the package, run `/remote off` and end the serve yourself
(`tailscale serve status` shows it). `/dictate` and `/voice` use your ChatGPT login or
`OPENAI_API_KEY`. `oms doctor` lists them
and the other tools that OMS can use (`gh`, `tailscale`, `ssh`, `tmux`, Slurm, language
servers); a missing one is not an error. Others that were looked at are in
[extensions](extensions.md).

## In Pi

Ask in plain words; the agent finds and uses the right tool itself:

- "Have another model verify that patch": OMS checks the worker's changes in a separate
  copy and excludes the original account and model combination from verification.
- "Start this review now and keep it running after I close Pi": confirm a
  one-time agent. Find its run ID in **Schedules**, stop it in **Agents**, or
  reopen the same session in the same directory for its result. This does not
  keep the whole conversation running or guarantee survival across a reboot.
- "Remind me when CI finishes" or "Check CI every morning": Pi asks for approval
  before [scheduling](architecture.md#schedules) recurring reminders or agent work.
  On Linux, `oms schedule startup` opts into restoring pending agent schedules
  and the following of [remote runs](machines.md#when-nobody-looks) when your systemd user manager next starts.
  At boot that needs linger, and for remote runs a key that works without your login's agent. Remove with `oms schedule startup --remove`.
  Ask Pi what survives a disconnect or reboot to see the current timer and reconnect options.
- "How is everything going?": repository, checks and pull request, agents, limits and context use.
- "Push this and fix it if CI fails", "handle the review remarks when they come": it waits in
  the background and goes on when there is something to do. Needs [`gh`](https://cli.github.com), logged in.
- "Undo what you just did", "take out only Claude's patch": that change goes, and
  everything done since stays.
- "Run the benchmark on the lab server", "submit this with 2 GPUs where I need not wait long",
  "how is my job?": on [computers you registered](machines.md), within limits you set.
- "Where were we?": goal, agents, files, checks and what waits, without a model call.
- "How are my other projects doing?": anonymous progress counts. Names and paths
  stay in the Agent Hub.
- "Split the change, then test the parts together before I apply them": ask for a
  [checked batch](architecture.md#groups-of-runs). A failed integration test
  leaves the individual patches available for review. Ask to retry the affected
  parts and their dependents, keeping successful independent patches.
- "Remember that this project uses uv", "forget that": a short note for later sessions of this
  project, this machine or every project. It asks you first for a preference or decision, for a
  note beyond this project and before deleting one; the code wins over a note.
- "Continue in a new session", "continue with another model": it writes a short
  brief and takes its running agents along. What it only proposed waits for your yes
  there too. `/resume` goes back.
- "Fix it until the tests pass": Pi shows the goal in the HUD. After each turn OMS
  checks GitHub CI or runs the commands you approved. A model's claim alone doesn't
  count as success. If you edit or stage files after a check, OMS asks for fresh
  [evidence](architecture.md#a-goal). A passing CI run must cover the clean
  commit checked out here. When a check fails, Pi is also told its likely cause: the code,
  the machine, the network, a flaky test or a failure the commit already had. Pi stops at its limits (20 turns by default, 50 maximum), after
  three turns without a tool call, or when the same failure persists. Escape pauses
  the goal. In the Agent Hub, `g` pauses or resumes it and `e` ends it. Goals survive
  `/reload` and handoffs. A new session in the same directory may suggest `/resume`
  for a recent goal, but it won't take over that goal.
- "Go on when the usage limit resets": a goal paused by a usage limit, and an agent run
  that meets one, even when it is asked for, resume at its reset (`waiting for reset 14:05`) if that is known and
  within 24 hours, and are routed and billed anew. A billing error ends the goal instead.

Long builds and tests can run in the background: Pi's own `bash` gets a parameter
for it. They stop when Pi quits, so a training of days belongs in a process of its
own or [on the cluster](machines.md#slurm). If another extension replaces `bash` later than at the start, for example
a sandbox with a command of its own, it must be loaded before OMS, or OMS's `bash`
stays in use outside the sandbox. `bash = false` in the [settings](providers.md#settings)
leaves Pi's `bash` alone ([details](architecture.md#a-background-command)).

The model decides when to ask for help.

What you need to know stays in view: uncommitted work, the checks of your commit, what is **left** of each
plan, running agents and whatever waits for you. With `oms` in tmux `auto` shows
it beside Pi from 140 columns by 20 rows if the width is at least 1.4 times the height.
Otherwise it fits above Pi from 80 columns by 50 rows. A smaller window gets one to four
lines above the input. Drag the pane's border for another size, which it then keeps, or close it like any
tmux pane; Pi goes on. `/oms hud height auto` makes it follow its content again, `/oms hud height 12`
keeps 12 rows; `[hud]` in the [settings](providers.md#settings) sets either for every session.
`/oms hud MODE` gives a dragged pane back the height of its content, or the one you set.
To drag, OMS turns on tmux's mouse mode for Pi's session in its own server while the HUD is on, and
gives the session its own setting back after `/oms hud off` and when Pi ends (`mouse = false` leaves
tmux's setting alone); with mouse mode most terminals select text with Shift held while you drag.

| Pi command or shortcut | What it does |
|---|---|
| `/oms`, `alt+a` | Agent Hub with reports and transcripts. In a diff, `n/p` selects a file, `f` previews applying it and `r` requests a revision |
| `/oms quota`, `/oms models`, `/oms doctor` | limits, models (current releases; `/oms models all` expands variants), login and probe details |
| `/oms use codex-work` | use another of your accounts for that provider; `/oms use codex` goes back |
| `/oms paid`, `/oms paid off` | which paid accounts you agreed to for this session; withdraw that |
| `/oms idle-compact`, `/oms idle-compact off`, `/oms idle-compact on` | check or change idle compaction for this session |
| `/oms footer oms`, `/oms footer pi` | two aligned rows below the editor, or restore Pi's own footer; lasts until Pi quits |
| `/oms hud MODE` | what stays in view: `auto` (default), `compact`, `minimal`, `sidebar`, `off` |
| `/oms hud height auto`, `/oms hud height N` | the pane above Pi follows its content again, or keeps N rows |

Pi keeps its own footer by default. `/oms footer oms` takes the single custom footer slot. `↑` and `↓` are session input and output, `R` and `W` are cache reads and writes, and `CH` is the last assistant response's read share of its prompt, not a session average. `CTX` shows current context use. The estimated dollar amount is not a bill. Narrow terminals drop secondary fields first. Other extensions' status messages stay below these rows.

The Hub counts OMS workers separately. Select a finished worker or open a model's 28-day route details for reported tokens. Cache reads and writes there are already **included** in input. The read percentage uses only input from runs reporting a read count, including explicit zeroes. Missing reports and ambiguous zeroes from older runs are excluded. This is not a measure of money saved. Don't sum Hub figures and Pi session totals.

## On the command line

These review examples use this repository's `origin/main`. In other projects,
substitute the branch your change targets.

```bash
oms status                                       # providers, remaining limits and active runs
oms models --all                                 # expand variants, not superseded releases
oms models --try PROVIDER/MODEL                      # let a new local model earn unnamed work, in a temporary repository
oms run "Is this locking scheme sound?"          # ask
oms run --action review "Check the retry logic"  # gets the uncommitted diff
oms run --action review --base origin/main "Ready to merge?"
oms run --action review --base origin/main...FETCH_HEAD "Review the fetched PR"
oms run --action delegate --write --provider codex "Port foo.py to Rust"
oms run --action delegate --write --verify "cargo test" "Fix the parser"  # in the OMS sandbox
oms run --continue ID "Also handle empty input"  # go on with that run: its files, its conversation
oms run --dry-run --action review x              # who would run, and why
oms run --dry-run --candidates --preference local-only x  # inspect loopback choices
oms cli codex-work login                         # a provider's own CLI, as one of your accounts
oms agents                                       # recent runs and their IDs
oms result ID --patch                            # inspect a worker's patch
oms schedule                                     # list work scheduled in Pi, and remote runs that are followed
oms status --usage --days 30 --by login           # group by provider, login, model, route or action
oms result ID --recheck 'cargo test'             # isolated check on the current files plus the patch
oms ci                                           # waits for GitHub's checks of this commit
oms ci --now                                     # checks, failed logs and open threads
oms ci --pr 42 --follow                          # watch successive heads until closure
oms ci --pr 42 --follow --issue 17               # owner watch: pause notices while the issue is closed
oms ci --pr 42 --follow --reviewer               # independent review, revisions only
oms machines                                     # registered hosts, remote runs and where their results are
oms machines --discover                          # devices of your Tailscale network
oms on lab -- make bench                         # run on a registered host named lab
oms reserve --require gpus=1 -- python train.py  # here, with a GPU that no other run of OMS gets
oms storage                                      # inspect remote copies of the code
```

A write run works in a disposable copy and returns a patch. Nothing is applied
for you. `--continue` goes on with one that ran out of time or failed its check, also with
another `--provider`. It keeps the original check even if the worker stopped before
running it. For an ordinary write run, use `--verify` to replace the check or supply one that was redacted.

Skills in `~/.agents/skills` serve Pi and the claude, codex and agy
workers alike. A review is handed `git status --short` and the diff, cut after 60 kB with
a warning about anything omitted. Files that look like secrets (`.env`, keys) are named
but left out. For a fixed range like `origin/main...FETCH_HEAD`, the reviewer reads
a detached copy of the target. `oms result ID --files 1` lists the first 100 files
and how much of the change the reviewer was given. This is not a record of
which files it read. Use `oms projects --with ../api` for a one-time view of
both checkouts. A link does not transfer a patch or grant permission to apply
one in a different worktree.

## Give one worker a whole change

In Pi use `oms_agents` with `action: delegate`, `write: true`. Give the goal,
paths, constraints and any local test instructions in `task`, observable outcomes
in `acceptance` (up to 4096 bytes), and a trusted offline command in `verify`.
The same fields are available in **Direct task → Isolated patch**, without Pi.
For example, in a Python project with tests under `tests/`:

```sh
oms run --action delegate --write --provider claude --preference subscription-only \
  --acceptance 'Reject negative counts, preserve zero and add a regression test.' \
  --verify 'python3 -B -m unittest discover -s tests' \
  'Fix count validation in parser.py and tests/test_parser.py only. Keep the API. Run the parser tests.'
oms run --continue ID 'The CSV path still accepts -1. Cover it too.'
```

The worker owns design, implementation, regression tests, self-check and repair.
OMS rebuilds the submitted patch on its saved base and runs the command there
in the offline sandbox, without the worker's ignored build files. This is not
an independent model review. Neither the command nor its output should contain
secrets: corrections can include the command and a quoted tail of a failure.

`status: succeeded` describes the worker. For this mode, only
`submission: reviewable` means a complete patch passed the check without a
reported blocker. Resubmitting an already reviewable patch without a change
is `unchanged`, not proof of a correction. `oms run` exits nonzero unless the
submission is reviewable. Check the actual diff, tests, scope and risks;
a green command cannot prove the criteria. There is no automatic apply, PR or merge.
For a specific gap send only the correction with the run ID. The patch, criteria
and command carry over; OMS resumes the conversation when possible. Web asks you
to re-enter the same check. Start a new task to change the contract. A failed
check never spends another model turn on its own.

## Limit compute use

On a Linux host with cgroup v2 and a regular systemd user session (`XDG_RUNTIME_DIR`
set to `/run/user/UID`), you can opt in to compute limits. This needs the standard
systemd hierarchy, delegated controllers and transient scopes supporting
`OOMPolicy=continue` (tested on systemd 255).

```bash
oms limit [--threads N] -- PROGRAM [ARG ...]
oms limit -- cargo test
oms limit --wait 60 -- cargo test               # wait at most a minute for spare CPU
oms limit -- pi                                  # plain Pi, foreground or background
oms limit -- oms run --action review "Check the retry logic"
```

`oms limit` starts one program in the current project, directly and before any shell
or CLI startup. Its arguments are not parsed by a shell again. Wrap the program
itself, not tmux. Start new persistent sessions from outside a limited scope;
use `[resources]` instead of `oms limit -- oms` for them. Without a `[resources]`
table, the CPU pool is 80% of the available
logical CPUs, rounded down (at least 1). The thread count is 4, or the pool size if
smaller; `--threads N` sets another count within the pool.

The thread count is passed in `CARGO_BUILD_JOBS`, `OMP_NUM_THREADS`, `OMP_THREAD_LIMIT`,
`MKL_NUM_THREADS`, `NUMEXPR_NUM_THREADS`, `RAYON_NUM_THREADS` and `OPENBLAS_NUM_THREADS`.
A lower positive count already set in one of them is kept. These variables are hints
to programs, not enforced limits.

To set your own limits, add this to `~/.config/oms/config.toml`:

```toml
[resources]
cpus = 16                # required: CPU total for your user, across projects
project_cpus = 8         # optional: at most 8 across all sessions of one project
threads = 4              # optional: default 4 or the smaller CPU limit
memory_high_mib = 24576  # per project: throttle and reclaim above this
memory_max_mib = 40960   # per project: hard limit
memory_swap_max_mib = 0  # optional, per project: swap limit; 0 disables swap
tasks_max = 1024         # per project: processes and threads
```

Memory and task limits apply to **each project's sessions combined**, not to each
session. Reaching the memory maximum can get processes killed (OOM); it does not
cap swap. `memory_swap_max_mib` does, separately from the memory maximum. Without
that key OMS sends no swap setting; as with the other limits, an existing project
slice must then have no swap limit. With it, a system that cannot show the limit
in `memory.swap.max` (for example, without cgroup swap accounting) refuses to
start the program. CPU limits are CPU time, not reserved cores or a bound on load average.
Projects have equal scheduling weights, **not guaranteed equal shares**. A project
with many busy processes can consume more. Set `project_cpus` to cap it, or omit
that key to let a single busy project use the whole pool. `--threads` cannot
exceed an explicit `threads` setting or the project CPU budget. Separate repositories
count as separate projects even with the same name; linked Git worktrees count as one.

The table also limits `oms` (Pi) and `oms cli ACCOUNT` sessions automatically, when
they actually start. A session that is already open, one you attach to and the tmux
server are not changed. A limited program's descendants inherit its limits, including
the OMS core it launches. The starting directory determines the group; changing
folders does not move a process. Commands started independently, such as `oms run`
or `oms serve` outside these sessions, need `oms limit` to join the pool. Separate
systemd services and timers (including scheduled agent runs) do not inherit it.
`oms reserve` is separate: it can count other projects' reservations against the
smaller capacity visible in a limited process, so it may wait even with idle CPUs.

OMS runs limited programs in transient user systemd units, created with
`/usr/bin/busctl`, and verifies the limits in the kernel. If the settings are invalid,
unsupported or conflicting, the new session does not start. Fix invalid user config
before opening a new session; existing Pi sessions can still be reattached. To
inspect the limits in use:

```bash
systemd-cgtop
systemctl --user status omscompute.slice
```

A command's scope goes away when its last process exits. Empty slices keep their
limits until the user manager exits, so concurrent launches cannot lose their
shared budget as another session closes. To change slice limits, **first close
all limited sessions and jobs**. Check `systemctl --user show omscompute.slice
-p TasksCurrent` and only when empty and no new work is starting, run
`systemctl --user stop omscompute.slice`. Stopping a busy slice kills its work.
For a batch job you would rather delay than add to a busy host, use `oms limit
--wait SECONDS -- PROGRAM` (1–3600). After entering the scope, competing starts
in the same OMS state directory take turns sampling the pool and project CPU
counters for 250 ms. A start needs at least half a CPU free in both budgets and
host CPU pressure (`some avg10`) below 25%. The available CPU count, rounded to
whole cores, further reduces the thread hints at launch. It does not change the
quota or retune a running process. Missing measurements or timeout prevent the
start. This is a bounded wait, not a persistent or FIFO job queue. There is no
wait for normal interactive launches or `limit` without `--wait`.

Remove `[resources]` to turn off automatic grouping for future sessions.

This is not a security boundary. It does not limit GPUs or control remote
machines, and OMS runs no daemon for it.

## Costs

Ask Pi for usage after a task, then use its request ID (not a worker ID):

```bash
oms status --usage --request ID --json
```

[Request usage](providers.md#usage-of-one-request) includes cache reads and
writes in input. Don't add `integration` to main usage or `continuation`,
`verification` and `retry` to worker usage. Check both `main_and_workers.missing`
and `attempts_missing_tokens` before comparing totals. A successful fallback
can provide a worker subtotal without covering its failed first attempt.
The two missing counts can overlap; don't add them. A local command that waits for Slurm can overlap both
scheduler queue time and execution; use `wall_ms` for the observed span.

Look there first whether the main or its workers are the larger part. For a lookup, `--profile fast`
tries a local model that fits before the light model of a plan. It is not meant for reviews or edits.
A lighter main is chosen in Pi, and Pi's own compaction setting decides how much of a long
conversation is read again with each request.

After a successful reply, a running Pi terminal or RPC session checks for **10 minutes idle
at 75% context**. At 50–75% it waits until **one hour idle** and checks again. Both require
at least 32,000 tokens, the same conversation and model, and a verified subscription or local login. A new input or another
compaction cancels the check. Active work, questions, queued messages and text in the Pi editor
block it. The check runs without a browser; browser-only drafts are not visible to Pi. It never
starts Pi, retries a failed summary or compacts again without a new reply. A summary itself uses
tokens and may use plan quota; net savings depend on future turns and prompt caching.
Use `/oms idle-compact off` to disable this for the session without affecting Pi's usual threshold.
Disabling compaction in Pi also disables this check. Manual `/compact` remains available.

A separate terminal's `oms on` isn't automatically charged to a Pi request.

By default, OMS routes work to subscription logins and can use
[verified local models](providers.md#models-on-your-computers) for light tasks.
[Routing preferences](providers.md#routing-preferences-and-requirements) can
restrict workers to this computer or to subscriptions, or let prior tool use and
checked patches qualify local models for more work. A worker restriction does
not change the main model. See [what was measured](evaluation.md).
You can use [multiple accounts](providers.md#several-accounts) per provider.
OMS does not pass API keys from your shell to workers. Metered or unknown billing
is blocked by default. See [paid runs](providers.md#paid-runs) for the settings
and approvals required to opt in.

When a plan could spend credits after its limit, OMS stops early. That margin
reduces the risk of overage but cannot guarantee zero extra charges.

More: [other computers](machines.md) · [architecture](architecture.md) · [evaluation](evaluation.md) · [development](development.md)
