# Providers

Checked on 2026-12-17 with codex 0.178.0, claude 2.1.351, agy 1.5.32,
kiro-cli 3.11.1 and pi 1.10.0, Pi's write run on 2026-12-18 with the boundary
described below. "Live" means a real model call was made.
A write check also tried to write outside the copy, and a cancel check stopped
the run while its shell tool was working and looked for survivors.

| | codex | claude | agy | kiro | pi |
|---|---|---|---|---|---|
| Plan | ChatGPT | Claude | Google AI | Kiro | logins made in Pi |
| Picked automatically | yes | yes | yes | no | no |
| Read-only by | OS sandbox | no write or shell tool | deny rules | denied approvals | read tools only, kept to an allowlist |
| Apps, plugins, MCP, hooks closed by | feature switches | tool list, empty settings | deny rule | untrusted workspace, denied approvals | start options |
| Write run | yes | yes | yes | no | where bwrap works |
| Instruction during a run | no | yes | no | no | yes (RPC) |
| Models from | `debug models` | control stream | `models` | `--list-models` | RPC `get_available_models` |
| Limits from | app server | control stream, no prompt; else the last run | `usage` | `/usage` | nowhere |
| Live: read-only | yes | yes | yes | yes | yes |
| Live: write, escape blocked | yes | yes | yes | – | yes |
| Live: cancel, nothing left | yes | yes | yes | no | – |
| Live: follow-up | yes | yes | yes | yes | – |

**Capabilities.** Each provider's status carries `capabilities`: what OMS does
with it through its adapter, which can be less than its CLI offers. The table is
`provider/caps.rs`. A level is `supported`, `unsupported` (OMS does not do it
with this provider), `experimental` (through an interface its CLI calls
experimental), `unknown`, `unavailable` (the CLI or its login is missing, or a
requirement on this machine is not met) or `verified`: supported and shown working
by a run of the installed version. A run shows only what it does itself: streaming,
usage reporting, a write that changed files, a resumed session. Read only and
cancel are restrictions on the run, and a receipt for an instruction does not
show that the turn used it, so these are never verified. A later run that fails
at it (a stream OMS cannot read, a result without usage) takes it back, a run of
a CLI that changed after it was read records nothing, and a new version starts
over at `supported`. Pi's `write` and `sandbox` are `unavailable` where its probe
cannot build the boundary below. OMS decides by `write`, `session_resume`, `live_steering` and
`queued_followup`; the others are informational. `oms_status about=models` and
`oms doctor` show them.

**Kiro** is used only when you name it. Its
[FAQ](https://kiro.dev/faq/) allows Kiro CLI and software development
automation, but forbids "third-party automation harnesses … that route requests
outside of Kiro's native interfaces". OMS starts the official CLI unchanged, yet
the text does not name this case, so automatic use is your decision: add
`"kiro"` to `order`. Its catalog has no effort levels, so an effort is refused.

**agy** accepts use as a subagent of another harness in its unmodified form
([FAQ](https://antigravity.google/docs/faq)). **Claude** runs through its own
CLI; Pi's Anthropic login is not used as a worker. While its worker runs a
command, the CLI's own sandbox holds an empty `config.lock` in the repository's Git
folder (seen with 2.1.358), so `git push -u` and `git config` there say "could not lock
config file" until that command ends. Try again then; do not delete the file.
In a write run every shell command goes through that sandbox, which on Linux needs `bwrap` and
`socat`: without them the run ends with the CLI's words. A command writes in the copy and in
the CLI's temporary folder and has no network. It can read other files of yours, such as a Python
environment, but not the logins of this computer (`~/.ssh`, `~/.gnupg`, `~/.netrc`, `~/.aws`,
`~/.config/gh`, `~/.pi`, `~/.codex`, those of further accounts, `~/.config/oms`, OMS's page).
The file tools stay in the copy.

**Pi runs** inside a boundary from OMS, because it has none of its own: its
working folder "does not prevent commands from accessing other paths". The
boundary is an allowlist: what is not named does not exist for the worker.

- Every Pi run, read-only or write, loads `src/worker.ts` of the installed
  extension with `-e`; the other start options stay, and the Pi you use never
  loads that file. Its tools are `read_file`, `list_dir`, `grep_files`,
  `find_files`, and for a write run `edit_file`, `write_file` and `shell`: not
  Pi's names, so a Pi that failed to load it has no tool at all. The probe asks
  Pi, without a model, whether the file loads; if not, Pi does not run.
- The reading tools take the path Pi itself resolved (`file://` addresses,
  `~`, look-alike spaces and all), follow its links once, and refuse it unless
  it lies in the run's folder (the repository, or the copy), the system
  (`/usr`, `/etc`, `/opt` and the like), the toolchains of the home directory
  (`~/.cargo/bin`, `~/.cargo/registry`, `~/.cargo/git`, `~/.rustup`,
  `~/.nvm/versions` without npm's own `etc/npmrc`, `~/.local/bin`,
  `~/.local/share/pnpm`) or `sandbox_read`. They refuse Git's own files (any
  path through a `.git` folder), whose settings can hold a key, and a search of
  a folder leaves them out; they refuse pipes and devices, which would hold a
  tool forever. So no login of Pi, Codex, Claude or `gh`, no `~/.ssh`, and no
  file the copy left out can be read. Pi's own file for a long command's whole
  output is in a folder of the worker's own.
- `sandbox_read` leaves out `/`, the home directory and its parents, `/tmp`,
  folders under `/run`, `/proc`, `/sys` and `/dev`, and any folder that holds
  or lies in a login (`~/.ssh`, `~/.gnupg`, `~/.netrc`, `~/.aws`,
  `~/.config/gh`, `~/.pi`, `~/.codex`, `~/.claude`, `~/.config/oms`), even one named outright
  or reached through a link; Pi's status names each.
- A `verify` command that failed says which folders Git ignores its copy lacks, at
  the top of the repository, where it started and in folders it names, such as a
  Python environment, and how to show one read-only: its full path in `sandbox_read`, a restart of OMS,
  and `cd` to the repository's path at the start of the command. It leaves the second
  part out where that path does not hold the copy's files. That the check failed for
  this reason is not claimed.
- `edit_file` and `write_file` refuse a target whose real path is outside the
  copy or in its `.git`, then write under bwrap, so a link swapped in after
  that check meets a read-only view. Where the copy is reached through a link,
  as where the home directory is one, it is checked by its real path and shown
  at both.
- `shell` runs each command under bwrap, in the same view: the system and
  toolchains read-only, the copy writable but not its `.git`, of the
  repository only what `git status`, `diff` and `log` read (`HEAD`, `objects`,
  `refs`, `packed-refs`, `shallow`, `info` and the copy's own entry), with its
  settings (`config`, `config.worktree`) cut to `[core]` and `[extensions]`,
  an empty home, `/tmp`, `/run` and `/etc/ssl/private`, a fresh `/dev`, no network, and only
  `PATH` (without folders named by where a program starts), `HOME`, `TMPDIR`,
  the locale, `TERM`, `TZ` and the toolchains' own variables; keys, even those
  `pass_env` gives Pi, stay out. A seccomp filter refuses every socket but
  the network's (`AF_INET`, `AF_INET6`, `AF_NETLINK`), which bwrap leaves
  empty, so no Unix socket of the host is reachable, even one in a folder that
  is shown, nor a vsock service of a virtual machine's host; pairs of
  connected sockets still work. It refuses new user namespaces, which would
  lift the rest (`clone3` reports itself missing, so C libraries use `clone`,
  which is checked), the kernel's key store, which holds the session's keys,
  io_uring, which would go around the filter, BPF programs, performance
  counters and `userfaultfd`, and kills 32-bit programs. The shell that starts
  bwrap has an empty environment and closes files a parent process leaked; no
  worker gets `BASH_ENV`, `ENV` or an exported Bash function (see Billing),
  which Pi's shell would run before the boundary. A program that needs a Unix socket of its
  own, as Python's `multiprocessing` can, fails there. It runs alone, never beside another tool, and what it starts ends
  with it.
- The probe runs the real boundary once: the copy must be writable, a folder
  outside it not, `/run` empty, only the loopback device there, and the filter
  set. Where that fails (no bwrap or one older than 0.5, as on Ubuntu 20.04,
  macOS, a computer other than x86_64 or aarch64, user namespaces refused, as
  by AppArmor on newer Ubuntu or on many clusters, no absolute `HOME`) Pi stays
  read-only, and a write run is refused with the reason. A write run uses the
  bwrap the probe found.
- Every worker, of any CLI, and every Git command of the core get a `PATH`
  without empty or relative folders, which would find a program in the copy.
- A new `.pyc` or `.pyo` in `__pycache__` or beside its `.py` source is
  treated as possible generated output, even after `git add`. OMS compares
  with the worker's starting snapshot, not just the index. Existing files,
  including untracked user inputs in that snapshot, remain eligible for edits.
  Suspected additions that would enter the patch are kept separately, not
  silently discarded, and prevent automatic inclusion in a combined batch.
- What a write run leaves out of its patch (files Git ignores, refuses or
  converts, suspected bytecode and repositories) moves next to the patch, in the run's
  `left-out` folder, readable only by the user, and the copy is removed: a repository the worker made in
  it would apply its own settings, and run their programs, when the user ran
  `git` there. In that folder each `.git` becomes `.git.left-out`, as does the
  `HEAD` of a folder laid out as a bare repository (names compared without
  case); one that cannot take that name, because the worker made it a folder
  already, is deleted. A `.git` at the top leads nowhere, so Git there stops
  instead. If a move or either step fails, the copy stays and is named instead.

**The socket of your Pi.** Each open Pi session listens on [a private socket](web.md#the-socket-of-a-pi-session),
and a program of yours that reaches it can write to that session as you. Workers of Codex, Claude
and Pi do not reach it on Linux, and read-only Claude and Kiro are offered no shell. Whether
agy in write mode does, or any worker on macOS, is unknown: nobody has tried.

**Instructions during a run.** Claude takes headless input. Pi workers now use
[`--mode rpc`](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/rpc-commands.md)
with steering. OMS keeps the same isolated tool list, disabled MCP and resource
loading, explicitly loaded worker extension and `--no-session`. It closes stdin
at `agent_settled`. A successful `steer` with disposition `queued` confirms Pi
accepted the instruction. It cannot establish that the worker used it. A
controlled test with Pi 1.10.0 delivered it to the next turn of the same
read-only run on a loopback stand-in. The live table above predates RPC.
Before sending new live text OMS rechecks the project's restrictions against
the receiving provider and model. A new denial or invalid policy stops the
instruction, not the already running process. Looking up an acknowledged key
doesn't send its text again. This is not a new login or quota probe.

Codex still runs through `codex exec`, which reads one task. The 0.178.0
App Server schema advertises `turn/steer`, `turn/interrupt` and `thread/resume`;
that is a different transport and not evidence of equivalent worker isolation,
permissions or billing. agy's stream input runs a turn per message, no more than
a follow-up. In a network-isolated `initialize` check, agy 1.6.4 ACP
advertised `loadSession` and session resume, not mid-turn steering. Codex
App Server initialized too. Neither probe authenticated or ran a model.
For Kiro it is unknown. For these the instruction
is `unsupported`, and Pi's extension starts it as a follow-up that waits for the
run. In contrast, a `rejected` instruction (for example, a different message
under an acknowledged key) returns the refusal. Pi does not silently start a
second worker. If appropriate, request a separate follow-up explicitly.
Pi sets `after_success` on a follow-up requested while that run was live.
If the predecessor fails or is cancelled between the steering reply and
admission, the follow-up does not run. An older core that does not know this
condition rejects the request rather than silently dropping it. You can still
explicitly continue a stopped writer from its files after it has ended.
Claude reports `command_lifecycle` `queued` for a message with a `uuid` once it has
taken it in for a turn, even while that turn still waits for its API (seen with
2.1.352); that is when an instruction counts as `acknowledged`, which does not
say that the work used it. A live haiku run did use one.

**Worker questions.** A delegate can finish independent work and leave a
final line such as `Question (technical): which parser?` or
`Question (user): may I drop support for this format?`. OMS keeps the
question with the report. The main model can reply through `oms_agents`
using the run ID, `reply_to` and the answer as its task. Pi asks the user
to confirm a proposed answer to a user question. This opens a follow-up
under the usual access and cost checks. Replaying the same answer in the
same session returns that run even after restart. Changing the answer for
that question is refused. Ordinary follow-ups still work. Optional
`Check:`, `Unresolved:`, `Limit:` and `Next:` lines feed bounded lists
under `notes`. A reported check is a worker claim. Only the core can
record a command result under `verified`.

**Approaching a timeout.** For a writing worker that accepts live instructions
on a known local or subscription route, OMS asks it once to finish with a short
handoff, with roughly 10% of its time left (1 to 30 seconds). This uses only the
existing input channel. A busy channel may skip it. That reminder cannot grant
more time, add a worker or prove that the worker answered. If the deadline
expires the core derives a handoff from the saved files and check status even
without a final answer. The next worker receives it along with any partial report.

**Corrections after review.** With Pi's built-in `tool_search`, load `oms_agents`
by exact name. Inspect the report or patch, then send only the delta, e.g.
`{ "action": "delegate", "id": "<latest run id>", "task": "Handle the empty list too" }`.
Use `ask` for a read-only question. Follow the **latest** result ID, not the
original one if the work has moved on. `verify` is a separate check, not an
instruction to the author. No follow-up applies changes to the user's files.

A follow-up stays in its worktree, even for a read: a saved conversation
can contain project data. Outside Git, use the original directory.

Pi workers use `--no-session`. For a successful local read in the same session
and directory, OMS can instead start the same model with a short brief: the
last task (1 KiB), last acknowledged or in-prompt correction (512 bytes), and
report (3 KiB), quoted as potentially stale data. Not a transcript or a cached
answer. Earlier constraints not in that brief should be repeated. A fresh
local session is identified in the route. It requires the same observable
model configuration on this host and still consumes a worker run. Changing
the account or endpoint, a failed read, and missing evidence cannot silently
send this brief elsewhere. This does not add a persistent Pi session or
support queueing on a live Pi read.

**Going on with a run that changed files.** A follow-up starts in a new copy with
the changes of the run before it and returns one patch with both, against the files
that the first one started from. Where those changes are in the user's files already, it
starts from these. If the run never got a copy, OMS uses the nearest one that did.
If the snapshot of a completed copy is lost, OMS stops before launching another worker.
The follow-up inherits the requested `verify` command even when the worker stopped
before the check ran. Supply a new command with `--verify` to replace it or if OMS
could only keep a redacted copy. The worker sees the end of a failed check's output.
With the same provider and model it also works at the same effort, unless the request
names an effort, a profile or `quality-first`.
Claude and Codex go on in their conversation (tried with 2.1.352 and
0.178.0: a killed session resumed in another folder of the repository and kept what
it knew; `codex exec resume` starts its commands in the old folder unless `--cd` names
the new one). agy (1.6.4) resumes too, but its shell stays in the folder that is gone.
So there, as with Pi, with another provider or account, or once another run went on with
the conversation, a new worker gets the files, what was asked so far and the last report.
Consecutive identical long requests are quoted once with a repeat count, only
when neither steering nor redaction could hide a difference. The current request
and any failed check are separate.

**Skills.** Codex and agy read `.agents/skills` in the repository and in the home
directory by themselves, as Pi does for the main model. Claude would not, since OMS
starts it without the user's settings, so OMS names those skills in its task and lets it
read their folders, never write them. One skill in `~/.agents/skills` thus serves
all four. Workers on Pi see only the repository and get none from the home directory.

**Persistent workers are deferred.** Two protocols would let a run take
instructions and stay resumable, but each loses a guard that the one-shot
adapters keep, so OMS does not use them yet:

- `codex app-server` (0.178.0) has `thread/start`, `turn/steer` and
  `turn/interrupt`, but none of `codex exec`'s `--ignore-user-config` and
  `--ignore-rules`. The user's configuration then applies to the worker: MCP
  servers (`-c mcp_servers={}` did not remove them in a test with a scratch
  configuration), its notify program, hooks, model providers and execpolicy
  rules. It becomes usable once app-server can ignore the user's configuration
  and rules, or a thread can start from a clean configuration instead of one
  merged onto the user's.
- `agy acp` (protocol checked on 1.6.0) has `session/new`, `session/load`, `session/prompt` and
  `session/cancel`, and takes `--sandbox`, but not `--settings`. Its sessions
  set only `model`, `thought_level` and `mode` (`default`, `accept-edits`,
  `auto`, `plan`). That loses `useG1Credits: false`, so AI credits could be
  spent, and the deny rules of a read-only run, so read only would rest on the
  user's own settings. It becomes usable once ACP takes settings, or at least a
  credits switch and permission rules per session.

On 2026-12-28 [isolated CLI checks](evidence/README.md#isolation-controls-on-the-official-clis)
confirmed the blockers three times each. Codex 0.178.0 App Server refused
both ignore flags. The disabled fixture MCP entry was still visible with
an empty table override. agy 1.6.4 ACP refused the settings option used
by the print adapter. Do not substitute these paths for live workers:
starting a server is not evidence of equivalent permissions or billing.

Installed CLI help rechecked on 2026-12-26 for Claude 2.1.358 and Pi 1.10.0,
and again on 2026-12-27 for Codex 0.178.0 and agy 1.6.4. Both of the latter
answered `initialize` in empty homes without network access. No login,
session or model call was made, so this does not test live cancellation,
billing or whether a running worker follows a correction. The [Codex App Server](https://developers.openai.com/codex/app-server/)
and agy ACP still lack the isolation switches described above. Codex, agy and
Kiro take a follow-up that waits for the run (`queued_followup`). Neither
persistent worker sessions nor pause and fork are enabled for Pi.

## Billing

- A worker inherits a short allowlist of variables. API keys, endpoints and cloud
  switches are dropped even if `pass_env` names them, except the key of the
  worker's own [account](#several-accounts), and a login variable goes
  only to the CLI it belongs to. So are `BASH_ENV`, `ENV` and exported Bash
  functions, which a worker's shell would run first. `oms doctor` lists what was kept back.
- `subscription` runs. `metered` and `unknown` are refused, in fallback too.
  `local`, a model on a computer of yours that Pi reaches, runs when it is named,
  and for eligible work also unnamed ([models on your computers](#models-on-your-computers)).
- A plan login and its remaining quota are separate questions, and so are
  credits. Status shows each one, or says that it is not known.

| | Beyond the plan | What OMS does |
|---|---|---|
| codex | pays from credits silently; no switch per run | refuses from 98%, and while limits cannot be read; reads them every 60 s during a run and stops it |
| claude | pays if extra usage is on | refuses from 98% unless extra usage is off; stops when the stream reports overage |
| agy | pays if AI credits are on | runs with `useG1Credits: false`, its official switch, so up to 100% |
| kiro | not reported | refuses from 98% |
| pi | accounts, limits and credits are not reported | runs when you name it, and says so in the route |

**What each provider reports and how OMS reads it.** All of it is read without a model
call. Percentages in the pane and in status are the share *left* ("8% left · week · 3d").

| | Asked with | What comes back | What OMS makes of it | Not read |
|---|---|---|---|---|
| codex | `codex app-server`: `account/rateLimits/read` | `primary`/`secondary` windows (`usedPercent`, `windowDurationMins`, `resetsAt`), limits of single models in `rateLimitsByLimitId`, a member's own cap `individualLimit` (`remainingPercent`, `resetsAt`), `credits.hasCredits`/`unlimited`, `spendControlReached`, `ordinaryUsageAllowed`, `rateLimitReachedType`, `planType` | one window per entry, named by its length (`5h`, `weekly`), and `individual` for a capped member; credits on → refuse from 98%; the refusals below | credit balance |
| claude | `claude -p` control request `get_usage` | `rate_limits.limits[]` (`kind`, `percent_precise`, `resets_at`, model `scope`, `is_active`), `locked_reason`, `extra_usage.is_enabled`, `credits_can_pay`, `spend_limit_reached` | `weekly`, `5h`, and `<model>-weekly` for a limit of one model; one that is not active is left out only while extra usage cannot pay (off, or at its spend limit, which also adds the note "extra usage spend limit reached: credits can't pay"); extra usage on → refuse from 98%; a locked plan is a refusal | |
| agy | `agy usage --json` | groups of models, each with buckets (`remaining_fraction`, `reset_time`) | `gemini-weekly`, `3p-5h` …, each for its own group of models; the pane shows the remaining share and reset for Gemini and Claude/GPT on separate rows | the group descriptions |
| kiro | `kiro-cli chat --no-interactive /usage` (text) | `resets on DATE \| PLAN` and `Credits (X of N covered in plan), P%` | one `monthly` window of P% used; credits beyond the plan unknown → refuse from 98% | — |
| pi | — | Pi reads no plan limits | "Pi reports no limits"; its routes run only when named, eligible local ones also unnamed | — |

A reading that fails says why in the provider's notes, such as Codex's own `failed to
fetch codex rate limits`; how long the last good one stands in is under
[How long a reading lives](#billing).

**Refusals beside the limits.** Codex can refuse plan use while its 5-hour and weekly
windows have room. OMS refuses then too, because it cannot tell whether a run would
spend the workspace's credits or fail, and names the cause instead of a window:

| Codex reports | Shown as | Ends |
|---|---|---|
| `spendControlReached` | workspace spend limit reached: the admin's setting; whether a run would use the plan or credits is unknown | unknown |
| `ordinaryUsageAllowed: false` | plan usage not allowed now; only credits would run | unknown |
| `rateLimitReachedType`, such as `workspace_member_credits_depleted` | limit reached, in Codex's words | unknown |
| a member's `individualLimit` without its `remainingPercent` | member cap unread: the cap may be spent | unknown |
| Claude's `locked_reason`, on any limit, of any kind | plan locked, with its reason where it is text | unknown |

Neither borrows the reset of another window, and neither expires by itself: it holds
until a later reading no longer reports it. `allow_credit_overage = true` accepts that
credits may pay, so these runs then start, except where the provider says that its
credits are off.

**What this cannot promise.** 98% is a margin, not a limit: percentages are
rounded, arrive late, and one long request can use more than 2%. What was used
before a stop is spent, possibly from credits. Only the provider's own account
settings rule that out. With `strict_no_overage = true` OMS runs nothing unless
the provider shows a current quota and credits that are off; that refuses Pi,
Kiro and any account that holds credits.

When Claude's stream says that its usage limit refused a request (`rate_limit_event`
with status `rejected`, or `system/api_retry` with `usage_limit`), the run's
`quota_exhausted` failure carries `resets_at`, the reset in Unix seconds. Other
providers do not say it in their stream, so it is absent there.

**How long a reading lives.** A login, its plan limits and its models are read by
starting the provider's CLI. A session keeps a reading for 5 minutes (15 seconds when
billing is unclear; while the limits keep failing to be read, 15 seconds, then 60, then
5 minutes), forgets it when a run of that provider ends, and reads again at
once for `refresh` (`oms status`; Pi's own panels do not send it) and before a run starts. The limits' reset time is
checked against the clock at every look. Sessions of one user share the readings of a
settled subscription login (`cache/`, private files): one of them starts the CLI, the
others take its answer for at most 5 minutes, so more sessions start no more CLIs. A
reading is shared only with a session with the same login, program (path, size, build
time), configuration directory, billing settings and `oms` version, whatever project,
shell or terminal each runs in (directory, tmux, ssh, locale, virtual environment); a login
with a key or any credential in the environment is never shared. Missing, metered or unclear logins
are shared for 15 seconds only. A run still reads fresh before it starts, so billing
checks are as strict as without sharing; what sharing can show is the state of up to
5 minutes ago, also after a new login or logout in another terminal. Commands such as
`oms status` always ask the CLIs themselves and keep what they read, for the sessions
and for `oms doctor`, which only shows the last reading. The file holds what `providers.list` shows, without
notes that contain an address. A reading takes at most 15 seconds (Kiro, whose `/usage`
opens a chat: 25), and one that fails, by time or because the limits could not be read,
is tried once more, so at most twice that, waiting for another session included. After
that the last good reading stands in for up to 15 minutes from when it was read: it is
shown with its age ("read 4m ago") and the note "this reading failed (…); the one from
4m ago stands", and runs are judged on it with the usual margins, but start only where
use since then cannot have moved silently to credits: credits known to be off (agy's
runs switch them off themselves); for Kiro, which never says, at most 80% used; with `allow_credit_overage`, always. Otherwise
the reading is shown and no run starts on it, and a Codex account shows billing unknown, as
for any Codex reading without limits. A login that now says
it is logged out or metered is a new reading, not a failure. Older than 15 minutes, the
account is shown as unknown with the note, such as "its CLI did not answer within 15 s",
and a run is judged as for any login whose billing is unknown; `oms doctor` still
shows the last reading, and `oms doctor --deep` waits for each login as long as its
reading may take.

### Paid runs

An account in the config is not consent to spend money on a run. Who pays is
settled in this order, and the first rule that says no ends it:

| Login | Allowed at all by | Named | Picked by OMS |
|---|---|---|---|
| a plan | always | runs | runs |
| an `[accounts]` key | its own `metered = true`, whatever `subscription_only` says, or the two switches below | asks you | never |
| a CLI's own login with a key | `subscription_only = false` and `allow_metered_api = true` together | asks you | never |
| who pays is unknown | `subscription_only = false` | asks you | never |

- `strict_no_overage = true` refuses all but the first row.
- **Asking.** In Pi a dialog names the account, the model and the task: no, this
  run, or every run on this account in this session. `paid_approval_minutes` ends
  that sooner; `/reload` keeps it, while `/new`, `/resume`, `/fork` and a handoff
  do not, and say so. The HUD and "how is everything going?" show it; `/oms paid
  off`, or asking the agent, withdraws it. Runs on that yes that still wait, for a
  place or for an earlier run, never start once it is withdrawn, over or left with
  another session; runs already started go on. After a no, the model cannot ask
  again until you write something. A question that gets no answer is a no as well,
  and the model is told it went unanswered: closed, aborted, or shown on a client that cannot answer it
  (pi-mobile shows this one on the phone; dialogs of the Agent Hub stay in the
  terminal). Each yes says "pay", so pi-mobile's voice mode wants "yes, pay" rather
  than a bare yes; but there the voice model passes the answer on, so do not approve
  paid runs by voice: tap or use the terminal. `oms run` asks on a terminal. A follow-up is asked for like any other
  run. Without anyone to ask, as in `pi -p`, the run is refused; `oms run --paid`
  is for your own scripts.
- `require_paid_confirmation = false` takes the question away: "asks you" becomes
  "runs". The last two rows may then also be OMS's first choice, and its
  fallback with `allow_paid_fallback = true`. An `[accounts]` key never is.
- `allow_credit_overage` is another matter: it lets a plan spend its credits.
- **What this cannot stop.** The main model has a shell. It could add `--paid`,
  which `run --help` lists, change the config, fake a terminal, talk to
  `oms serve` itself, or call a paid API without OMS. Keep a key
  out of the environment Pi starts in if that worries you, and set a limit with
  the provider.

### Several accounts

Every provider can have more logins next to the one its CLI uses by itself: other
subscriptions, or API keys. Each gets a name in `config.toml`:

```toml
[accounts.codex-work]              # another subscription
provider = "codex"

[accounts.claude-api]              # an API key
provider = "claude"
key_env = "WORK_ANTHROPIC_KEY"     # the variable that holds the key, not the key
metered = true                     # allow paid use of this account, after a question

[accounts.router]                  # a key for one of Pi's providers
provider = "pi"
pi_provider = "openrouter"
key_env = "WORK_OPENROUTER_KEY"
key_as = "OPENROUTER_API_KEY"      # the name Pi knows it by, if another
metered = true
```

`oms cli codex-work login` logs in (`auth login` for claude and
`auth login PROVIDER` for pi); `oms cli codex-work` opens that CLI as that
account. Restart OMS after a change of the file.

- **Use.** The name works wherever a provider's does: `--provider codex-work`, in
  a request to the main model, in `order`. `/oms use codex-work` in Pi puts it in
  the place of `codex` until Pi quits, and `/oms use codex` goes back. Each
  account has its own limits, places and failure record; a follow-up stays with
  the account that holds the session. `deny_providers` covers every account of a
  provider.
- **Directory.** A login lives in its own directory,
  `~/.local/state/oms/accounts/NAME`, or in an existing one given as `home`.
  For Pi keys kept in `models.json` or `auth.json`, set `home = "~/.pi/agent"`.
- **Keys.** OMS hands a key only to a worker of its account and removes it from
  everything it records. The CLI gets it as an environment variable, so programs
  that this worker starts can read it. A paid account runs only when a request names it and
  [you agree](#paid-runs), never from `order`, as a fallback or through `/oms use`.
  OMS sees no spending for keys; set a limit with the provider.
- **No rotation.** OMS uses two subscriptions of one provider in turn only if you
  put both in `order`. Whether that is allowed is up to the provider's terms.

| | Login directory | Key |
|---|---|---|
| codex | `CODEX_HOME` | `CODEX_API_KEY`; a wrong key shows in the first run only |
| claude | `CLAUDE_CONFIG_DIR` | `ANTHROPIC_API_KEY` |
| kiro | `XDG_DATA_HOME`, which tools the worker runs see as well | `KIRO_API_KEY`, which OMS treats as paid even if a plan covers it |
| agy | `HOME`, so its worker also misses your Git, SSH and toolchain settings | none; use Pi with `pi_provider = "google"` |
| pi | `PI_CODING_AGENT_DIR` | the variable of each provider |

Checked with empty directories: each CLI kept the accounts apart. A false key
reached OpenAI, Anthropic and, through Pi, Google, which refused it; Kiro lists no
models for one. A second real login and a paid run were not tried.

`home` under `[providers.codex]` replaces the CLI's own login instead of adding one.

### Pi's providers

Pi reaches models through logins of its own, API keys and custom providers in its
`models.json`. OMS asks Pi which models it can use now (RPC `get_available_models`,
offline) and, for each provider among them, which kind of credential it has
(`auth check --no-refresh`); it reads no credential and calls no model. Each model gets
its class, its maker (`vendor`) where the id tells it, and where it computes
(`execution_location`):

| Class | What | Runs |
|---|---|---|
| `subscription` | a sign-in Pi documents as a plan, at that plan's own address | also picked by OMS, where `[providers.pi]` lists name fragments |
| `unknown` | another sign-in, such as OpenAI's at api.openai.com (an API organization may pay for it per token, which OMS cannot tell), or a plan sign-in sent to another address | only when named, with `subscription_only = false`, as a paid run |
| `metered` | an API key | only when named, as a [paid run](#paid-runs) |
| `local` | an `http(s)` endpoint on this computer (`localhost` or a loopback address such as `127.0.0.1`, `[::1]`, `[::ffff:127.0.0.1]`; `0.0.0.0` is not one) or on one listed in `own_hosts`, by exact name; an address with `\` or another sign a URL parser could read otherwise is `cloud` | when named; unnamed as described [below](#models-on-your-computers) |

```toml
[providers.pi]
own_hosts = ["gpu-box"]             # computers of yours that serve models to Pi
```

Pi's Anthropic sign-in is not used for workers: Anthropic keeps plan logins in its own
client, and `claude` is there. A Google sign-in in Pi that does not work concerns Pi
alone; agy has its own. One model through several routes stays several routes, each
with its own account and limits; `vendor` says that they are one model. Each model
also carries `last_verified_at`, when a run of that account on it last succeeded,
taken from the run records. This and the observed tool and patch checks exclude
known substitutions, including another release of a Claude alias when both
versions are known. A missing version cannot establish that the alias moved.
In the pane each provider in Pi has a row, such as
`github-copilot  available · Pi reports no limits` or `ollama  local · qwen… · up` (`down`,
or `not checked` before routing has looked at its server).

### Pi's own model

Workers are checked by the core. The main model belongs to Pi, so the extension
checks it, from the kind of login only. `/oms quota` shows the result:

| | |
|---|---|
| `verified subscription` | a plan login of a provider Pi documents as one; sent |
| `local` | an endpoint on this machine; sent |
| `verified metered` | an API key, or a Claude login, which Anthropic bills per token in Pi; stopped |
| `unknown billing` | virtual models, unknown logins (OpenAI's sign-in at api.openai.com among them), keys that may belong to a plan; stopped |

For both Pi and its workers, OMS recognizes a plan only at a canonical
lowercase `https://` URL on the provider's domain or a subdomain. Use the
published endpoint without user information, explicit ports (even `:443`),
spaces or backslashes. A different spelling can leave billing **unknown**
even if a browser would normalize it to the same URL. Local main models
use HTTP or HTTPS at `localhost`, `127.0.0.1` or IPv6 loopback, optionally
with a port. This identifies the endpoint, not what a proxy does next.

Pi cannot refuse a model switch, so the request is stopped before it is sent:
prompts, follow-ups, retries, compaction and cache warming. Not covered: Pi
without this extension, calls other extensions make on their own, and credits a
plan may spend by itself. Name a provider in `allow_main_providers` to use it
anyway; workers stay on subscriptions.

## Usage of one request

On AGY, final token counters cover the **conversation**, including earlier
turns. A resumed worker counts its newly completed model steps, not the
conversation again. Thinking is part of output. No separate step report means
unknown usage on resume. Older receipts are not rewritten.

Ask Pi for usage. The summary includes the previous request in this session,
or the current request when there was no earlier one. Its opaque ID also works
with `oms status --usage --request ID --json`. The same rotating ledger now
groups main turns, compactions, worker runs, provider attempts, verifications
and background commands. The ID goes along with an accepted session handoff.
A new user prompt or a scheduled notice that starts its own turn starts a
new request. Pi can deliver more input without another run-start event.
A correction between tool calls keeps the current request and its budget.
User or schedule messages delivered together after a completed final answer
start one new request when Pi reads them, not when they are queued. A queued
message removed before delivery spends nothing. This distinction follows the
answer boundary, not the label the sender put on a message.

A worker continuing a previous run keeps the original request ID
when available, even across a later prompt. A background group starting a
turn on completion uses the request that launched the group, not the last
prompt or the owners of reused parts. If an older group has no request ID,
that turn remains unattributed. Results delivered inside an ongoing turn do
not split that turn's usage.

For workers with a recorded command check, `fresh_checks` and
`continuation_checks` show passes (`yes`) out of checks (`of`) separately.
A successful process with a failed check counts as a failed check. Missing
checks, independent opinions and job exits are not passes or failures here.
`failed_check_workers`, when present, is the usage of those entire worker
runs, **already included** in worker totals. It can overlap retries and
follow-ups. It measures neither avoidable waste nor final patch acceptance.
A follow-up can be new work, not necessarily a correction.

Identical text can be saved in two different Pi compactions. OMS uses the
current branch's matching saved entry for both usage and the checkpoint,
not a previous event with the same text. It checks the leaf and follows
up to 512 metadata entries. A message, context edit, model change, missing
entry or deeper chain can prevent confirmation. In that case OMS skips the
checkpoint and receipt and blocks further token- or time-budgeted starts on
the affected request in that session. The ledger alone can undercount.
The checkpoint is added to the
matching summary only in model context; a branch or model change clears it.
A manual `/compact` before the first prompt after a resume can have no
current request. A successful save then starts its own accounting record;
it doesn't guess an owner from the last session. A cancelled compaction
creates none. An automatic cut without a known request stays unattributed.

`main_and_workers` includes main, compaction and ended worker reports, plus
retained attempts that have no terminal run yet. When present, the latter
also appear in `unsettled_attempts`. The total is then **partial**, for
example while a worker's patch is being checked. Do not add these attempts
again. Once a terminal record appears, the reconciled worker report replaces
its attempts. `worker` and `workers` still describe ended workers only.
`initial_main` and `later_main` split the measured `main` turns by Pi's
explicit first-reply marker. They are not additional costs. On older records
and ambiguous first markers, `turns_without_position` counts unclassified
turns. Rotation, retries and delayed reports do not promote the earliest
remaining row to first. Pi sends the marker only to a core advertising
`turn_position`. A queued correction during tool use stays on the existing
request; a follow-up delivered after a final answer starts afresh.
`integration` is the subset of main usage for turns started by a background
result. It doesn't establish a review or adoption. `turns_without_origin`
counts main turns without that information, including older Pi records.
`continuation`, `retry` and `verification` describe overlapping parts of worker
usage. Don't add them to the total or assume every continuation is rework.
Pi cache reads and writes are already included
in the input figure. `uncached` excludes cache reads; `input_excluding_cache`
excludes both reads and writes and is unknown without both counts.
`pi_total_tokens` preserves the positive `totalTokens` values supplied by Pi
for main turns and compactions. `pi_missing_totals` counts the others.
`pi_total_mismatches` counts individual retained totals that disagree with
complete input (including cache reads and writes) plus output. Missing or
partial components cannot prove agreement. Pi may normalize this figure itself. It is not a separate charge, a worker total or
a substitute for an invoice. Credits and missing reports have their own fields.
A null count is unknown. Reported sums can be partial when a provider omitted
usage, a write failed, results are still pending or older rows rotated out.
Even a failed attempt can have missing tokens. Pi's price estimate is excluded: it is no bill, and its
built-in and refreshed tables can disagree.

Replaying the same turn, admission or worker attempt within one request
counts once. An admission is identified by run ID and attempt number. Its
creation time and token estimate must agree, including missing estimates.
If retained copies disagree, `conflicting_receipts` is true. Read these as
**partial figures**, not a total: the first retained copy is shown, not
necessarily the correct one. No new budgeted worker starts on that request. This is
separate from rotation, terminal corrections and scheduler updates.

`pending_estimated_tokens` sums the known estimates of outstanding starts.
`pending_without_estimate` counts reservations without one. No known estimate
or a sum too large to represent gives `null`. Only in the latter case is
`pending_estimates_overflow: true` present, and any configured request token
limit has no room for new starts. Neither estimate is a measured charge.

`damaged_receipts` means a retained row named this request but could not
be read. This can happen after an interrupted write or when another core
wrote a newer format. The figures exclude that row. New budgeted starts
for the request are blocked. On eviction the ID goes into the same loss
index as a readable row. A false flag cannot rule out a missing row or a
write cut short before its request ID could be read.

An attempt can report usage before the worker's patch is checked. If the
controller dies during that check, the recovered run may lack the latest
counts. The request summary and admission check use the sum of distinct
retained attempts when it covers both sides of the terminal report and
exceeds at least one. Otherwise the terminal counts stand if they cover
the attempts. The two are never added. If neither covers the other, the
request shows unknown input, output and cache counts for that worker;
admission keeps the larger observed count on each side. This doesn't
rewrite the run or reconstruct attempts that never reached the ledger.
The wall time spans retained local events. An admission alone gives no
finish time. Only the first retained admission for each attempt can set the
start of this span. A remote action in a local run receipt marks the request
damaged, not a second measurement of the remote job. Missing start times need not
hide the interval from creation to finish. Reversed or unrepresentable
endpoints withhold wall time. Queue and execution times sum across
parallel runs with one-second resolution. `queue_sum_secs` and
`execution_sum_secs` count only runs with an observed start between creation
and finish. `local_missing_phases` counts the rest, including runs refused
before starting. Each sum is null without any readings or on overflow;
a measured zero is still zero. `job_execution_seconds` is the subset
of `execution_sum_secs` spent in background commands, including waits, not CPU
time. `jobs_missing_execution_seconds` counts missing readings. The time spent
integrating code within a turn is not measured separately.

`worker_endpoints` counts the endpoint classes of retained worker attempts,
including retries. `local` means on this computer, `remote` another endpoint
registered as the user's own, `cloud` a service, `unknown` no recorded class
or no observed process start. A refused preview isn't a dispatch. These are
catalog classifications at launch, **not** proof that a request arrived, or
that a proxy didn't forward it. They don't describe the main model, web,
MCP, shell commands or file transfers. No endpoint URL is put in these rows.

`remote_runs` counts remote commands launched from tracked Pi background jobs
in the same directory. `remote_gpu_seconds` sums reported Slurm allocations
(GPUs × elapsed seconds per task), not device utilization or billing. Only the
latest observed attempt of each remote run counts. A requeue replaces the old
reading. `remote_missing_gpu_seconds` counts runs without a usable measurement,
including plain SSH, pending jobs and incomplete task lists. The sum is null if
none were measured. `remote_execution_seconds` separately sums reported elapsed
seconds for finished SSH commands or individual terminal Slurm tasks. Array
tasks can overlap; do not add their sum to wall time or to a command that waited
for them. `remote_missing_execution_seconds` includes older records without a
reading. Remote runs do not add workers, tokens or local execution time.
A standalone `oms on` outside a tracked job has no request to charge.

`remote_queue_seconds` sums submit-to-start seconds on the scheduler's clock
for the latest complete terminal Slurm tasks, including holds. This is a
sum of task waits, not the longest wait shown for a machine example and not
local `queue_sum_secs`. An unknown or reversed timestamp on any task withholds
that run. `remote_missing_queue_seconds` counts such runs, pending or incomplete
jobs, plain SSH and older records without a scheduler reading. A simultaneous
submit and start is a measured zero; no readings gives null.

Request JSON also sums `remote_preparation_ms` (snapshot), `remote_transfer_ms`
(push) and `remote_collection_ms` (last complete automatic collection for the
current attempt). These are parts of elapsed time, not extra wall time.
The matching `remote_missing_preparation_ms`, `remote_missing_transfer_ms`
and `remote_missing_collection_ms` count remote runs without such a reading,
including ones without configured results. A manual `--get` does not count.
A receipt can arrive after the launcher exits. It cannot replace job status,
and a different Slurm submit time invalidates it. As with the manifest, an
array uses the latest visible submit time, not a separate download per task.

`remote_observed_gpu_seconds` is a different view, **not** an amount to add
on top. It sums known allocations from retained terminal tasks, including
previous attempts. Each remote ID, array index and Slurm submit time counts
once. `remote_observed_tasks` includes the ones with missing GPU counts;
`remote_observed_tasks_missing_gpu_seconds` counts that subset. If no usable
allocation was seen the sum is null. Only individual retained task rows with
a submit time qualify. A requeue between observations, an indistinguishable
same-second submission, truncated arrays, earlier ledger versions or rotation
can leave gaps. This is not a complete lifetime cost.

Optional `[limits.request]` thresholds apply before starting another worker or
provider attempt in the same request. Every core reserves under the same ledger
lock. If a retained ledger cannot be read, a budgeted start fails instead of
assuming the file was empty. After an interrupted append the next writer
separates its row with a newline; this cannot recover a damaged row. A
cancellation keeps the place spent and any usage reported. A worker
limit counts distinct admitted runs. If the admission and attempt rows have
rotated out, a retained worker start still counts once. An unstarted refusal
or a shell job does not. If the core knows that earlier usage for the request
rotated out, it refuses additional budgeted starts rather than treating a
partial history as a fresh allowance. Already running work continues. The
[rotation record](architecture.md) holds only the last 63,550 distinct affected
request IDs. A false `rotated` flag is not proof of completeness: older cores,
external removal and expiry of that record can all leave gaps. A live worker
that already started still has to pass the retry check. This cannot recover
lost attempt counts. A retry limit counts additional attempts
on the same run, excluding providers skipped before starting. Main and worker
tokens include cached input. The clock starts at the earliest recorded turn
or admission. With a compatible core and a token or time threshold, the
extension records the assistant reply requesting a worker **before** the
start, not just after the worker returns. This includes a group or multiple
calls in one reply. The main model may already have spent the allowance.
Progress updates show what remains after the tools; they are not a guarantee
that the next start will be admitted.

With a request token limit, the core also reserves an estimate before each
start. It uses the median reported input plus output of whole runs over the
last 28 days for the same login, model, local configuration, action and mode.
At least eight reports with positive input are required. The whole-run median
is a floor. With at least eight successful fresh starts without fallback (same
category if requested), their median raises the estimate if higher. A start that would
exceed the remaining allowance is refused. With too little history the estimate
is unknown and only existing charges and estimates constrain the start.
`pending_estimated_tokens` and `pending_without_estimate` describe outstanding
reservations separately from actual usage. A matching attempt or final run
retires the estimate; a missing terminal record can keep a reservation in
place until ledger rotation. Whole-run history may include past retries.

These are thresholds on retained observations, not a spending guarantee.
If adding reported input or output would overflow the counter, that sum
is unknown and a configured token limit blocks new starts for the request.
An unreported, unconfirmed or rotated record cannot be counted. In-flight
workers may finish above a token or time threshold. OMS never stops Pi's main
model or cancels other work to honor these thresholds. They do not apply to
commands or calls outside a tracked request. All existing provider and billing
limits apply even when request thresholds are unset.

When delegating implementation, name the relevant files in the task. In the
same core, request, session and directory, OMS can point the new agent to up
to six locations in those files from accepted read-only reports among the
last eight indexed for that scope. `./src/file.rs` matches `src/file.rs`;
a bare `file.rs` doesn't match files deep in the project.
For an explicit symbol like `parse_value()` or a backtick-quoted identifier,
it can also use citations on lines that mention that exact symbol. OMS
keeps a short list of citations in memory and checks file identity and change
time again. Links and private files are excluded. Only locations are shared.
A report from a pinned copy doesn't seed the original's index. OMS checks
up to eight candidate locations in up to six files. It reads each file once
per checkout, up to 64 KiB. In place, a line must exist in that prefix.
For a separate copy, both files must fit and match byte for byte. Missing,
unreadable, non-UTF-8 or NUL-containing data gets no hint. This can omit
valid lines, including when the prefix ends inside a UTF-8 character.
The report's `evidence` checks paths and metadata, not file contents. Of the first 128 citation
matches, at most 20 distinct local file references with positive line numbers
count. An initial `./` is normalized for display only. Only a citation
without that prefix can supply a hint to a later delegate. The original
report is not rewritten.
When a worker starts with reused locations, its route records their count,
not a claim that it read or understood them. A reference is not proof that
the cited line exists or that a finding is correct.
An independent question, review, verification, group or continuation gets no
such hints. A citation is a starting point and does not certify a finding.

In a multi-file review, OMS can point to up to six changed files where the
diff adds a line mentioning a requested symbol. This can expose callers,
interfaces or tests alongside a definition. The hint uses only the already
filtered prompt diff, without indexing the tree or running Git again.
A partial diff gives a partial view. A matching name alone does not prove
that a call resolves to the definition under review.

Long reviews and independent answers retain all prose, distinct high and
critical findings and up to three other findings in the first message.
OMS groups exact repetitions of the same claim under its highest severity.
It shows how many details were folded. Read the full answer in Agent Hub
or with `oms_agents` result and its run ID. Short, failed and truncated
reports keep their normal presentation. This does not change severity in
the original, command results, verification requirements or readiness to apply.

## How one is chosen

Pi can ask for another agent at any step. The background command receipt
suggests using the wait for independent work. After a command fails or an
agent tool returns, OMS can show the remaining admission budget and up to
six live run IDs, actions and states on this branch. It skips empty or
unchanged updates and shows at most six updates per request. Reads, listings
and search matches are not evidence of independent work. Pi already sees
the results: OMS neither parses paths nor repeats diagnostics as instructions.
It uses the existing tool results and Pi's turn boundary, asks for
no extra turn, and starts no worker itself. Choosing to continue alone,
change instructions, cancel, or delegate newly discovered work stays with
the main model.

`oms_agents cancel` on a local background command can report `Cancelled`
when the existing terminal notification confirms it. The tool waits up to
500 ms for that notification (one waiter per job, at most 32 jobs), not
another model turn or status call. `Cancelling` means only that a stop was
requested. A job can still finish normally. This does not change remote
stop permissions or wait for unrelated work.

A provider or model you name is used or refused, never replaced. By default the
first one in `order` that can do the job is taken, moved down or up by what can
be observed:

1. failed twice in the last ten minutes: last
2. for opinions, reviews and checks, same vendor as the main model: later
3. little of its plan left: later, from 90% used, or from 70% for work that is
   not `deep`
4. at least half left in every applicable active window, all resetting within the hour: earlier, also not
   for `deep` work. As in step 7, a kept, stale, future-dated or unresolved
   reading cannot earn this preference. It can still restrict admission
5. only when all those rules tie (and no `task_kind` or `quality-first`
   applies, see [below](#routing-preferences-and-requirements)),
   compare outcomes for that exact login, model,
   action and read/write mode over the last 28 days. Only candidates with eight
   distinct judged starts exchange positions: successes explicitly accepted or rejected, and
   runs out of time that were rejected. Follow-ups count toward usage, total elapsed
   work and the verdict summary, not as new deliveries for ranking. Route previews
   show how much of that work was follow-ups (not necessarily corrections).
   An applied patch without a verdict is neither a success nor a failure for
   ranking, even if its worker check passed. Unscored entries keep their places.
   For this comparison, an effort suffix on a Gemini or versioned Claude slug
   does not change the model. Dotted and dashed Claude versions and their date
   stamps follow the served-model check. Provider-qualified names stay distinct.
   New rows keep the selection separately when the served model is missing,
   unsafe to record or ambiguous (for example, a `[1m]` request with just the
   base model reported). They count toward route costs and admission estimates,
   not ranking. A different reported release is still its
   own model. Old rows did not distinguish a selection from a provider report;
   their original attribution is retained, not independently confirmed.
   The smoothed adoption estimate below ranks 75% or more before 50–74%,
   then below 50%. These thresholds are conservative
   defaults, not a measured prediction of quality. A route in the best band stays
   equal to an unscored one, for the next two rules and for parallel workers.
6. For non-`deep` work, among otherwise tied subscription accounts before
   truncating fallbacks, put one behind the rest whose worker usually takes at least **twice as
   long** as the fastest one's: the median of its successes of this action and mode in 28
   days, excluding queue time, follow-ups, fallbacks, failed checks and work judged
   partial, rejected or superseded. It takes eight of them to be called slow or fast. With `task_kind`, both medians
   must also be for that exact category, with at least eight judgments each. A related
   category or an action-wide average cannot stand in. Even one category mixes tasks of
   different sizes, so a smaller gap is ignored. On the same 20 questions about this repository
   Gemini Neon took 55 s, Sonnet 26 s and Sol 31 s, and all were right in at least 39 of
   40 (2026-12-30). `history = false` turns this off.
7. Among equally quick subscriptions for an unnamed delegation, if one
   would use the service of Pi's verified plan, prefer other subscription CLIs
   with fresh readings below 70% used. This is a tie-break, **not** proof of
   shared billing, login or quota. Pi does not apply it for API keys, metered
   Anthropic OAuth, local endpoints or unknown billing. Claude on AGY is still AGY. Never override `quality-first`, select an older model for
   its allowance or change a continuation this way. Within the preferred set
   (otherwise all quick peers), move those with at least **20 percentage points more left**
   than the leader to the front, keeping their relative order. Compare the most
   used applicable window for each selected model, not the whole provider. For
   example, with Codex at 68% left, Claude at 98% and AGY Gemini at 98%, the
   order becomes Claude, AGY, Codex. AGY's separate Claude/GPT pool does not
   count against Gemini. Skip this comparison if any peer lacks a usable
   reading, has an unresolved pool or relies on a reading kept after a failure.
   With a smaller lead, prefer a plan below 70% used whose last applicable
   window resets within two days and at least twice as soon as the leader's,
   unless it has 20 points less left. Unknown resets do not earn this preference.
   `max_fallbacks = 0` still lets OMS choose the first attempt; it permits no retry.
   Percentages indicate headroom, not equal token budgets or monetary value.
   List prices are not compared: what 1% of a week was worth at list price differed
   more than tenfold between plans when it was measured (2026-12-29).

`oms status --usage --days 1 --by login` and the web's recorded plan readings
also show percentage points per day when there are at least three increasing
observations across at least an hour, the last within an hour, with one known
future reset. A drop or changed reset starts a new interval. A warning means
continuing at that rate from the last observation would use up the window before
reset. This includes other sessions and non-OMS use. It is neither a charge nor
a per-job forecast, and does not authorize or force any work.

To prefer Claude for coding without pinning every job, set the top-level
`order = ["claude", "codex", "agy"]` before the first TOML section (retain any
other accounts you want in the pool). Among equals this sends a solo delegate
to Claude, an overlapping one to Codex, and the next solo job back to Claude.
It does not change the main model, force delegation or override eligibility,
quota pressure, task evidence or explicit choices.

For **parallel unnamed workers**, the above order is the starting order, not a
reservation. Among equally ranked subscription choices at the front of that
list, OMS tries the first worker slot on each account before taking a second,
then the second before a third. A lower priority for quota, service sharing or
observed speed is not a tie: OMS tries those slots only when the preferred ones
are full. A preview names only the leading tie. OMS uses the same slot locks across Core processes
and records `parallel` in the run's reasons when this changes the choice. This
is placement, not a failed attempt. A preview reserves nothing. A single worker
still starts with the highest-ranked eligible account; no extra worker is
started to balance usage. Naming the account, resuming a session, or restricting
the request to local models disables this spreading. An account outside the
fallback budget is not brought back in to fill an idle slot.

An explicit verdict takes precedence over patch application for routing.
For this tie-break, a reply, a test failure alone, partial or superseded work,
infrastructure failures and cancellations do not count; a run out of time counts only
when what it left was rejected. It uses the existing bounded
usage files, never prompt or source text. It cannot add a provider, change a
named model, resume elsewhere, turn a paid account into a fallback or override
eligibility or quota. The run's route records these reasons and why others were skipped. Its
`candidates` list every login looked at, once each: `chosen`, `fallback`,
`tried` (ran first and failed) or `skipped`, with its reasons and, for a skip,
the failure kind: little quota left with the share, a capability the adapter
lacks (`write` for Kiro), a missing login, a paid account, or a login outside
`order` (Kiro and Pi by default), which is never read for it; Pi is read when a
model on your computers may take the run. `oms run
--dry-run`, `route.resolve` and `oms_status about=models` show routing choices
without asking a model; the Hub's report shows them for a run. Small tasks need
no worker at all; the tool text tells the main model so.

For local models, both the tie-break
and the cost preview use only evidence from the same observed configuration.
If rechecking a queued route reveals a policy refusal or a change of account,
billing or endpoint, OMS stops rather than trying another login.

A dry run also reports observed **cost**, not a recommendation. For each
eligible choice it matches the final login, model, action and read/write mode
in the last 28 days. It gives the sample size, unsuccessful count (including
cancellations), median seconds from request to finish including queueing and
fallbacks, and median input tokens where reported. Zero on old rows cannot be
distinguished from missing usage, so only positive counts enter that median.
With `--task-kind`, cost samples must match the category exactly, even when
ranking has to use broader evidence. If all samples (at least eight) are fresh,
single-route runs with confirmed models, complete token counts and explicit
accept/reject judgments, the preview also shows acceptances and **worker totals**
including rejections. With at least one acceptance it divides those totals by
acceptances, rounding input and output up separately. Cache reads and writes are
parts of input, not additions. For the same exact category the preview also
reports accept/reject counts by **selected** effort (at least eight judgments
per level, up to six levels). This is a request setting, not measured thinking.
Missing token counts do not erase judgments, and missing effort on older runs
is never inferred. These counts exclude continuations and fallbacks.
An acceptance isn't proof of final verification or savings over direct work.
Without a category, different tasks can be mixed. Loads and cache policies can
still vary. Of these figures only the time can change the
route, by rule 6. None predicts quality or price. Add the main session's preparation, integration,
rework and verification costs when deciding whether delegation is worthwhile.
Actual worker starts do not scan the ledger again for this explanation.
Pi reports provider and model separately. New records keep both as
`provider/model` when available. Old bare names cannot be assigned to a
provider reliably and do not count toward a qualified choice. A floating Claude
family alias matches observations of the release its label names now, and no
other. Without a label it can have no matching samples even after use.

### Routing preferences and requirements

A worker request may carry `requirements`. All fields are optional, and they
travel with the run through fallbacks and group parts. Unknown fields are refused.

```json
{"requirements": {"preference": "prefer-local", "task_kind": "bug-fix"}}
```

| JSON field | `oms run` flag | Meaning |
|---|---|---|
| `preference` | `--preference` | one of the values below; unset uses `[routing] preference` |
| `task_kind` | `--task-kind` | a category to match history: starts with a letter, at most 32 ASCII letters, digits, `_`, `-`. It is recorded, so put no task text or private data in it |
| `route_id` | `--route-id` | require the previewed account, model (including the reported alias version), billing, local configuration and effort. Needs the explicit provider and model. Preview again after an upgrade or a route change |

| Preference | Effect |
|---|---|
| `balanced` | the default order; experienced local models can also take heavier work |
| `prefer-local` (alias `conserve-subscription`) | an eligible local model ranks first; plans remain fallbacks. Includes `own_hosts` |
| `local-only` | only models at a loopback endpoint on **this computer**, not `own_hosts`; otherwise the run is refused |
| `subscription-only` | only subscription models; no local, metered or unknown ones |
| `quality-first` | reorder by recorded adoption, when there is enough evidence |

Preferences and requirements never grant anything. [Billing](#billing), project
denials, capabilities, quota and paid consent still apply, and a named provider or
model is still used or refused, never replaced. `subscription-only` is separate from
`[billing] subscription_only` and does not change it. If the config's `preference`
is `local-only` or `subscription-only`, a request with a different one is refused.

`subscription-only` is per request, not a privacy boundary: repeat it for a new
verification request or set it as the default. A resume pins the original login
and model. `local-only` applies to workers, including follow-ups and checks of
that run. If you switched the Pi account, explicitly name that account and its
local model; unnamed local-only routing refuses rather than ignoring the switch.
An external main model has already received your input; use a local main session
for end-to-end locality. This setting cannot move existing queued or live work. Without a named model it looks only at the CLI's own `pi` login,
needs `[local] auto = true`, and the [local rules](#models-on-your-computers) apply.
A named one must be a loopback model of a Pi login without a key or `metered`. It
cannot be combined with paid consent, never waits for a plan's reset, and is refused
when a Pi login lists the same model ID twice. It restricts the endpoint OMS calls;
it cannot tell whether a server or tunnel there forwards requests elsewhere.

**History.** With a `task_kind` or `quality-first`, automatic
choices are compared independently using the same minimum of 8 adoption
outcomes per route in 28 days. A category query first looks for exact matches,
then related labels (ignoring case, `-` and `_`, and grouping `debugging` and
`fixbug` with `bugfix`). Broader action/mode results remain visible but cannot
rank a route for a specific category. Partial acceptance is counted separately,
not as a rejection. The estimate is `(accepted + 2) / (judged + 4)`, rounded to
a percent, or unknown without judgments. The sample weight `judged / (judged + 4)`
is not the probability of a correct answer. A route
with at least 8 check results and fewer than half passing moves down; then come
the 75% and 50% adoption bands.
Recent outages and sharing the author's vendor still lower priority before this
comparison; `prefer-local` also preserves the local preference. **This reordering
can override the main-model vendor, low-quota and expiring-quota rules, and the
usual place of a local model.** `[routing] history = false` turns off all history
reordering.

**Preview.** It starts no worker, though OMS may read provider status and ask local
servers for their model lists and load.

```sh
oms run --dry-run --candidates --preference prefer-local --action review "Review this change"
```

This prints JSON. The RPC form is `route.resolve` with `"details": true`; in Pi it
is `oms_status` with `about: "routes"` and a `route` object (16 rows per `offset`;
give `provider` and `model` for one row's detail). Up to 256 routes show rank
for automatic choices, exclusions for refused options, `route_id`, billing,
location, context, efforts, read and write capability, quota, health, local load
and 28-day evidence. `automatic_exclusion` on a local option explains why it
cannot be picked automatically even when naming it is allowed. For example, a
successful question does not establish that the model has produced a patch
that passed a check. `excluded` instead describes a refusal for the named route.

Unjudged applications count toward `applied`, not the shares of judged results. The
legacy usage summary (`groups[].adopted`) describes patches put in or
accepted in whole or part, not the routing signal (`evidence_28d.adopted`).
Neither a check in the worker copy nor applying a patch proves integration
checks passed.

`state` distinguishes discovery, reachability, prior successful execution and
recorded adoption decisions. `quality-observed` can include rejected results:
read the counts before inferring quality. `unavailable` means the endpoint
check failed. `null` or a missing
value means unknown or no record, never zero, healthy or unlimited. Evidence with
`exact: false` is not limited to the requested `task_kind`. A capability says what
the adapter can do; `observed` records when successful runs did it. Neither says
the next run will succeed. Evidence from another Core can take a minute to
appear; `providers.list` with `refresh: true` reloads the records. Load is displayed, not used for ranking; the
[pressure check](#models-on-your-computers) happens at dispatch. A later run can
differ from the preview as state changes.

```toml
[routing]
preference = "balanced"   # default for requests that set none
history = true

[local]
workers = 4
# servers sharing one GPU: together they also take at most `workers` runs
groups = [["127.0.0.1:8000", "127.0.0.1:8001"]]
```

`groups` holds up to 16 lists of 2 to 16 `host:port` servers, each in one group
only. It limits OMS runs, per server and per group; it does not measure the GPU.

**Asking in plain words.** The main model has to turn your words into these fields,
so check the preview when it matters, and set the config for a standing rule.

- "Save my subscription; use local models where they can." → `prefer-local`
- "For the next workers, nothing may leave this computer." → `local-only`
  (not retroactive, and not the main model)
- "Use only my plans for this review." → `subscription-only`
- "This is a bug fix; pick what has done best." → `task_kind: "bug-fix"`, `quality-first`

None of these guarantees speed or quality: history mixes different tasks and loads.

**Changed behavior.** Requests without these fields route as under
[How one is chosen](#how-one-is-chosen), with these changes: a result is no longer
checked by the same model ID even through another login (generic IDs such as
`auto` or `default` excepted); a model ID that one login lists twice is refused,
so register a separate Pi provider name per endpoint; and among several eligible
local models OMS now prefers, in order, one with a checked patch (write runs), one
that has used tools, then the larger context window.

### Models on your computers

A model that Pi reaches on this computer or on one in `own_hosts` uses no
subscription allowance. It still competes for compute, memory and server
slots. The local billing label does not imply spare GPU capacity or zero
operating cost. OMS may pick it unnamed through Pi when all of these hold:

- its server lists it: `GET {baseUrl}/models` answers within 1 s, over plain
  HTTP and without a key, in at most 256 KiB. Routing checks up to 8 distinct
  servers together within 1.25 s, in addition to fresh cached answers. A later
  request can cover the next eight. Unchecked ones are unknown and not picked.
  This computer is reached without a name lookup. The answer holds for 60 s for every session; only routing asks, never the
  HUD, and OMS never starts or stops the server. The address OMS keeps and shows has
  no user name, password, query or fragment.
- a run on it has succeeded before (`last_verified_at`) with the same endpoint,
  model ID, context window and effort settings; an update of Pi keeps it. Name it once to
  start or after a change. For loopback only, a `fast` read-only `ask` that
  itself sets `prefer-local` or `local-only` (`[routing] preference` alone does
  not count) can instead try a new model (task ≤4,096
  bytes). OMS stops the trial after 60 seconds or the caller's shorter timeout. Discovery itself
  never sends a test prompt. Success does not establish tool use or quality.
  Replacing weights behind identical metadata is not detectable.
- the work is light: a read-only `ask`, a `review` whose diff is under 20 kB unless
  it asks for `deep`, or a read-only subtask of the `fast` profile. Other work
  (`deep`, verification, larger reviews, non-fast delegates or any writes) can also
  go unnamed to a local model under `balanced`, but only with tool use on it
  in the last 28 days. A write run also needs a patch
  with a passing check, a review an earlier review with tools, and a verification
  an earlier verification with tools, in the same period. Follow-ups never do.
- the task and diff, at about 4 characters a token, take at most half of its
  context window; the rest is for its instructions, what it reads and its answer.

These are **automatic dispatch** rules, not a restriction on a model you
choose. A dry run for deep work, verification, writes or a larger review can
report a `preview only` local option after the same billing, catalog, scope and
context checks. Name the account and model to select it. Prior success does not
prove reasoning quality or workspace isolation for a different task. A known
local window is budgeted for a named request too; this estimate cannot count
all tokens a worker will read later. A queued Pi run must recheck a refreshed
model's billing and local configuration before dispatch.

`oms models --try MODEL` lets a new local model earn that without your files: a small
write with a check, a review of a planted bug and a verification, each run by name in a
temporary repository that is removed afterwards. It prints what the model managed and
exits 1 if anything failed. That counts as experience like any other run: a passed write,
review or verification opens that kind of work, and any one of them opens
`fast` read-only work and small reviews. Fast writes still need a recent checked patch
and tool use. A wrong answer is recorded as rejected, which opens nothing; the same
holds for any result you reject. These short runs are left out of the times and adoption
rates that routes are compared by. It takes models at your own servers in Pi's own login,
the only one that unnamed local work uses, and counts for that model at that address.

Add `--skills` to this same trial for up to six more calls on the named local model.
OMS scores Korean instruction following, log counting, file search with at least
two tool calls, strict JSON, a marker in a 26 KiB prompt, and a checked follow-up
on the first patch. The follow-up needs a passing write. It carries files forward
even when the CLI cannot resume a conversation. For repeat trials save `--json`
output, including elapsed seconds, tool count, input tokens when available and the
local configuration fingerprint. These exercises sample specific behavior. A tool
call count alone cannot establish which files were read or the model's context limit.

Before registering a model, `python3 -I scripts/local-compare.py PORT MODEL` compares
raw OpenAI-compatible servers on `127.0.0.1`. Use only a trusted local port. It sends six
synthetic requests sequentially (temperature 0, 512 output tokens each; `--rounds 1` to `3`).
For reasoning models, run a separate trial with e.g. `--effort low --max-tokens 2048`.
The output limit includes reasoning. An omitted effort uses the server default, not necessarily
low. Keep length-limited failures in the original results; do not pool different budgets.
No credentials, project files, real tools or conversation history are used. It checks the
advertised and returned model ID, strict JSON answers and a simulated tool call. Timing is
end-to-end per HTTP request, including the first one, not server startup. Compare like-for-like
hardware, engine settings and load. This direct test does not use Pi, register a model, record
worker experience or prove a real patch passes. Reserve compute before running it.

For a load trial use `oms --json models --try MODEL --load` instead. It submits
1, 2, 4 and 8 read-only questions on a loopback model, stopping after a failed
round. The global, server and shared worker limits still apply. Each trial uses
a disposable repository and a checked answer. Reported wall time includes
waiting. The `before` and `after` readings show the server's cumulative queue
and first token means in ms and generated token count. When available,
`server_interval` uses differences in the [vLLM counters](https://docs.vllm.ai/en/latest/usage/metrics/)
during a round. These include *all* clients on this server. Missing, ambiguous,
or decreasing counters cannot establish throughput. A decrease on any
scheduler can mean a restart, even if totals grew. That makes the entire
interval unknown: other counters might already have caught up. A restart
where all counters catch up between scrapes can be invisible. Compare against a separate
measurement with CUDA activity on a known shared GPU. OMS cannot infer shared
hardware from a model name.

By default it ranks first for `fast` work and is otherwise the fallback after the
plans, even past `max_fallbacks` unless that is 0, so a spent or limited plan hands
the run to it instead of a wait for a reset. A recent failure moves it last like any other, and
`on_quota_exhausted = "stop"` still stops. The route says why, as `local: up,
verified 2h ago, a read-only question`, or why not, as `local models:
vllm/qwen4: down (connection refused)`. When nothing else can take the request, the
refusal gives that reason too, and the account and model to name if one on this computer
would take it then. Before the run starts on it, OMS asks the
server again, and one that is down by then is passed over with `transport_error`. A failed run falls back as usual and is
recorded. Its server takes `[local] workers` runs at once (4 unless set), named or
not, since it is usually one GPU; `localhost`, `127.0.0.1` and `[::1]` on one port
are one server. `[local] groups` adds a shared limit across servers. These runs do not count against Pi's `max_provider_workers`. When
all are taken, a run OMS picked it for moves on to its next choice (`limit_reached`
in its attempts) and waits only when it is the last. `[local] auto = false` turns
the unnamed choice off.

Other clients can fill the server even when OMS has room. For plain HTTP `/v1`
on loopback only, a worker about to start also checks `/metrics` without a key
(200 ms limit). Cached responses reporting an HTTP `Age` over two seconds
and explicit Prometheus timestamps outside the last two seconds are ignored.
Prometheus text timestamps are Unix milliseconds. A trailing exemplar's
value and timestamp do not replace the server sample. A live scrape without a
timestamp cannot detect stale data inside the exporter. A nonempty vLLM
waiting queue, running requests at or
above `[local] workers`, or KV cache at least 95% full can send an automatic
choice to the next eligible route. Before switching for queue or KV pressure,
OMS waits 150 ms and looks once more. The worker cap still applies immediately.
If the second look fails or omits a queue or KV reading, the first reading
for that gauge stands for this decision. The fresh reading must cover the
same `engine` and `model_name` as each earlier pressure signal. An explicit
zero can clear that queue; stale data or a zero from another engine cannot.
This two-scrape check uses temporary fingerprints, not retained labels or
a physical GPU identity. Like `workers`, requests are counted for the
whole server: all its engines and models together, told apart by vLLM's `engine`
and `model_name` labels alone. A repeated sample, or one that differs only in
another label such as an exporter's `pid` or a `replica`, may be the same
requests, so only the largest counts; separate servers behind one address that
share both names are thus undercounted. A sample without an engine or model may
be the total of those that have it, so it is not added to them. The KV cache is
that of the fullest engine. Each gauge is checked separately, without
adding OMS slots to requests that may already include those workers. A named server instead
waits up to 30 seconds, less with a shorter request timeout, then reports the
limit. Missing or unfamiliar metrics are unknown, not proof of free memory;
the worker limit still applies. This does not reserve a GPU, stop other work,
start a server or infer available VRAM from a model's name. A server that you start with
[`oms reserve`](machines.md#reserve-what-a-run-needs) holds its GPU until it ends.

### Picking a worker for a bounded task

Do a known one-step fix directly. For independent work, choose the profile by
what must be decided, not by the number of words in the request:

| Work handed off | Profile | Built-in matches on Codex / Claude / agy |
|---|---|---|
| Locate a definition, extract specified facts, compare a short list against a source | `fast` | Luna / Haiku / Hydrogen |
| Ordinary implementation or review (default for delegate and review) | `scoped` | Terra / Sonnet / Helium |
| Investigate an uncertain cause or design a change | `balanced` | Sol then Terra / Sonnet / Neon |
| Review a risky change or resolve conflicting evidence | `deep` | Astra / Opus / Neon |

Choose reasoning separately. For example, two `scoped` reviews may use `--effort low` for a mechanical comparison and `--effort high` to explain conflicting test results. Reassess on follow-up, not on a timer. Explicit effort must be supported; it is not silently substituted. Without one, the core can use evidence from a failed check, quality preference and the selected model's advertised default. For a follow-up, requesting `quality-first` now overrides inherited effort, not an explicit effort on that follow-up. A check with missing-input hints, no exit code or an exit code outside 1–123 is not by itself a reason to raise effort. This does not change a running worker or start a retry.

For example, `oms run --dry-run --profile scoped 'Implement the specified parser change'`
previews the current choices. In Pi use `profile` on `oms_agents`. This is a
selection hint, not a price list. The main model chooses whether to delegate;
OMS does not classify prompt text, call a second router or send another job to
compare costs. Bound the requested output and pass locations already found.
In Pi, `/oms prices` (or `oms_status` with `about: "prices"`) shows the current Pi catalog's reference USD per million fresh input, output, cache-read and cache-write tokens, in that order. A `>N` row replaces the base rates above N input tokens **in one request**. The second ID is the comparison catalog, not proof of the served model. Claude family aliases require a reported version. Missing matches and all-zero plan tables show `?`, not free. Confirmed local execution with local billing counts as $0 marginal API spend; hardware and electricity are excluded. Remote endpoints do not inherit this assumption. Rates follow Pi's registry, including overrides; they are not a live vendor quote, a subscription debit or a spending grant. Compare equivalent work, including the worker's initial context and expected review. This lookup does not reorder routes or add prices to every turn.

Routine delegates and reviews start at `scoped`. If the entire family is absent and neither profile was customized, an implicit request may use `balanced`; a named profile, an excluded model or an empty list cannot trigger that fallback. Ask and verify still default to `balanced`. Choose `deep` for a high-risk review, not simply because the action is review.

Kiro and AGY may list older Claude or GPT releases even after their own catalogs have been deduplicated. OMS compares matching families with the original CLI's current or saved catalog (up to 30 minutes old), without a new probe. A known older release remains visible and explicitly selectable but is excluded from profile selection, including quota fallback. This is a catalog comparison, not a release-date estimate; absent evidence leaves the existing profile rules in force.
An explicit model or effort still wins. The provider setting `scoped` overrides
the built-in fragments; if only `balanced` is customized, scoped inherits that
list. A missing match does not silently select a premium model. Account order,
exclusions, permissions, quota checks and local eligibility still apply.

agy uses Neon for both `balanced` and `deep`; the model alone does not fix effort. Carbon
exists, but Google ranks it beside Neon, not above it, both draw on the same
quota, and it has no `xhigh`. Name it if you want it.

agy's own `3p` allowance also covers its Claude models (Opus, Sonnet), with
buckets apart from Gemini's. Automatic choice takes Gemini first; once Gemini's
group is at 95% used or more and `3p` has room, agy's Claude model stands in
(Opus for deep work, otherwise Sonnet, at the catalog's default effort), and the
run's route says why. A missing or expired reading for the other group is not
spare capacity. A malformed bucket or remaining fraction outside [0, 1]
cannot confirm a subscription. For reviews these count as Anthropic, so a Claude main
model ranks them below another vendor. Argon and the orchestrators stay out of
automatic choice. Naming a model still works as before.

agy's allowance and login are its own entitlement. `agy usage --json` names
groups of models (Gemini; Claude and GPT) with a weekly and a five-hour limit and
says no tier, so OMS shows the plan as "tier not reported" and never as Ultra or
Pro. A Google AI Ultra login elsewhere (Gemini web, Pi) has nothing to do with
it, and OMS never copies agy's credentials into Pi. Each model's quota group is
the one whose usage listing names it; the model-id prefix only stands in when
usage says nothing.

agy reports the model it served, with an effort suffix (`claude-sonnet-5-5-low`).
OMS strips the suffix, a `provider/` prefix and a date stamp, then compares with
the model it asked for. The same model says nothing. Another model of the same
vendor adds a note ("served X instead of Y") to the run record and result. A model
of another vendor (asked for Gemini, served Claude) sets `served_mismatch`, is
flagged in the result and Agent Hub report, shows as `≠model` in the HUD, and
does not clear the provider's recent failures. If you named the model, the run fails with
`model_substituted` and keeps the text; without a named model it stays a success of
what ran, never of Gemini. The check applies to every provider that reports a served model.

Efforts come from each CLI's own catalog, per model. An effort a model lacks is
an error. Pi would lower it silently, so OMS asks Pi for its model map first.

Places are file locks that the kernel frees when a session ends or dies, so a
crash leaves none behind. A run that finds all of them taken waits and says so;
nothing decides who is next.

## How models are shown

For Antigravity, the Models tab groups the complete `agy models` list by
model vendor under **AGY**. Efforts stay with the model. The account tab and
HUD instead show each AGY quota pool once, with both short and weekly limits
where space allows. Select a pool to see the models that draw on it. A pool
named Claude/GPT does not mean GPT is available: only a listed model can run.
These allowances are not the direct Claude, Codex or Pi accounts.

In the Agent Hub, `/oms quota` opens **subscriptions**. Connected accounts appear
automatically. Codex 개인 and 학교 label the default personal plan and education
plans without changing login IDs. Each quota group shows its tightest window or
an overriding restriction. `a` includes missing and signed-out logins.

`/oms models` groups the catalog, marks the current Pi model with `★ Main` and
shows a shared Codex ID once. Use ↑/↓ to select, Space to fold or expand, and `a`
to expand the current variants. In either tab, Enter shows details (including separate
routes and prices), Esc goes back, and `r` refreshes both tabs. Browsing uses one
snapshot. On open and refresh, the Hub and the separate tmux HUD pane ask up to eight configured plain HTTP
loopback endpoints for their model lists in parallel (one second, no key or
inference). Online means the server listed that ID, not that a run succeeded.
This check does not change routing's cache or contact other computers.

Opening a model's details reads 28 days of local run history once per snapshot.
Each login and full model ID has its own success count, median execution time
(excluding queue time), verify results and patch decisions where available.
Adoption includes partial acceptance. These counts describe past runs, not a
quality rating or permission to use a model. No samples means unknown. With an
older core that cannot group by route, details omit the history.

`oms models`, account details and `oms_status about=models`
show each account's models from the core's one view (`models` of
`providers.list`). It reads the shape of names, never a list of them:

- OMS retires older versions **before routing**. On the same login and route,
  `gpt-9.10-sol` supersedes `gpt-9.2-sol` and `gpt-9-sol`, regardless of list order,
  profile or recent use. Different inner providers, vendors, billing, hosts and
  variants (`-mini`, `-healthcare`, `-32b`) stay separate. Names with no
  comparable release, including aliases such as `sonnet`, stay available.
- An undated ID takes precedence over its dated snapshots (`…-2026-01-02`,
  `…-20260102`). For fully dated snapshots, the most recent date wins.
  A trailing month and day (`v3-0324`) is not a minor version. Yearless
  snapshots tie with each other and yield to a fully dated release of that
  version. A variant may appear on its base row as `+healthcare`.
- Listed Claude context variants stay distinct. Adding `[1m]` to an unlisted
  full name cannot restore a known retired base model. When Claude Code names
  a release in a matching label (e.g. `Sonnet 9.3`), OMS shows `sonnet (9.3)`
  and retires older base releases on that route. The selector is still `sonnet`;
  `alias_version` in JSON is catalog metadata, not a served-model report. No
  version is inferred from a bare alias or an ambiguous label.
- What automatic routing picks on that account for each profile by its settings
  stays, marked `default` (an ask's profile), `fast`, `scoped` or `deep`; a spent plan keeps
  these marks. So does a model that a run of that account last succeeded on in the
  past 30 days, as far as the kept run records go (`used 3d ago`). A model on this
  computer is marked `local`, and `only when named` where routing runs it only then.
- An account that needs a login, or is a metered API key, is one line with its
  count. So is a group of Pi's models paid for otherwise than the account, such as
  an API key Pi found: `openai (billing unknown): 45 models, run only when named`.
- An account that shows the same models as an earlier one says `same as codex`,
  or `same models as codex, but:` with the rows whose efforts differ.
- `oms models --all`, `/oms models all`, the Hub's `a`, `oms --json models` and
  `oms_status about=all_models` expand current models only. Explicitly requesting
  a retired model fails; OMS never substitutes the newer ID. This is based on
  the current catalog, not a permanent blocklist. Refresh to pick up changes.
  No provider files, Pi's native `/model` catalog or run history are modified.

## Settings

OMS uses `oms` under the XDG config, state and data directories (by default
`~/.config/oms`, `~/.local/state/oms` and `~/.local/share/oms`). [Reservations](architecture.md#reservations)
are always in `~/.local/state/oms-reserved`, whatever those variables say. Use `OMS_BIN` to select a
core in Pi.

Unknown configuration keys stop startup. For example, the obsolete top-level
`[notify]` has no replacement: remove that table and its entries, keeping the
next table. For a simple misspelling OMS can show a key-only `-`/`+` suggestion
when a single expected name is one edit away. Check the value and meaning
before you edit, especially under `[billing]`. OMS never applies the hint.

`~/.config/oms/config.toml`, all optional; these are the defaults:

```toml
order = ["codex", "claude", "agy"]
pass_env = []                       # more variables for workers, `NAME` or `PREFIX*`
sandbox_read = []                   # more folders Pi workers may read, such as a Python environment
tmux = true                         # open Pi inside tmux, so that it outlives its terminal
bash = true                         # background commands in Pi; false leaves its bash alone

[hud]                               # or only `hud = "auto"`
mode = "auto"                       # or "compact", "minimal", "sidebar", "off"
height = "auto"                     # the pane above Pi follows its content; or 2 to 60 rows
mouse = true                        # mouse in OMS's own tmux server: drag the pane's border; false leaves tmux's setting

[billing]
subscription_only = true
allow_metered_api = false           # needs subscription_only = false as well
allow_paid_fallback = false
require_paid_confirmation = true    # ask before each run that may be paid per use
paid_approval_minutes = 0           # how long "every run on this account" holds; 0: the session
allow_credit_overage = false
strict_no_overage = false           # run only where nothing beyond the plan can be spent
allow_main_providers = []           # Pi providers the main model may use anyway
on_quota_exhausted = "switch_or_stop" # to another subscription; or "stop"
overage_margin_percent = 2.0
recheck_secs = 60                   # limits during a run, where the stream lacks them

[limits]
max_parallel_workers = 3            # per Pi session
max_global_workers = 6              # over all sessions of this user
max_provider_workers = 3            # over all sessions, for one account
max_nested_depth = 1
max_fallbacks = 2
timeout_secs = 1800                 # an agent run, a verify command, a goal's check
keep_runs = 200                     # of agent runs, as many of patches nobody decided on and of local commands
job_head_mib = 16                  # local command log prefix (3–1024), plus up to 1 MiB tail

[limits.request]                    # optional, all unset by default
# workers = 8
# retries = 2
# tokens = 200000
# seconds = 1800

[goal]
check_sandbox = true                # a goal's check: no network, an empty home

[routing]
preference = "balanced"             # see Routing preferences and requirements
history = true                      # let recorded outcomes reorder choices

[local]
auto = true                         # models on your computers may be picked unnamed
workers = 4                         # runs at once on one server of yours
groups = []                         # servers sharing one GPU

[providers.agy]                     # name fragments, matched against the catalog
fast = ["hydrogen"]
scoped = ["helium"]
balanced = ["neon"]
deep = ["neon"]
exclude = ["argon", "orchestrator"]                 # never automatic, still usable by name
```

A repository can only narrow this, in `.oms.toml`.

```toml
deny_providers = ["agy", "kiro"]    # or one login of Pi: "pi/xai"
```

Files in nested directories add to it and cannot take anything back. `codex` and
`agy` also cover the same vendor's login in Pi. An unknown name or a file that
cannot be read refuses every run there, so a typo does not open the project.
Use regular files of at most 64 KiB. Symbolic links (including broken links)
are refused: replace a linked policy with a reviewed copy in the checkout.
OMS checks again in the original directory after preparing the worker's
copy and prompt, before starting its CLI. A new denial or invalid policy
stops the launch, not a worker already running. The check and process
creation are not atomic. A run may already have a slot and a budget
reservation; its `starting` notice alone does not prove a model call.

`oms doctor` and the Pi status report describe the configured worker preference.
`local-only` concerns worker routing. Check Pi's main provider separately.
MCP servers, web tools, extensions, remote commands and file transfers can
each have their own destination. A program update retains the version of the
last successful run separately from the installed version.
