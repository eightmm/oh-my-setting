# Your other computers

OMS, the project and every login stay on your workstation. A server or cluster needs only
Linux, `ssh`, `bash` and Git; nothing of OMS is installed there. (From a laptop or phone you log in
to the workstation instead: [README](../README.md#from-your-other-devices).)

## Registering one

In `~/.config/oms/config.toml`, any number of them:

```toml
[machines.lab]                    # the name you and the agent use
host = "lab"                      # what you would give to ssh; the name above when left out
role = "slurm-login"              # workstation, development, slurm-login or compute
scheduler = "slurm"
root = "~"                        # OMS keeps its copies in ROOT/.oms
data = "~/data"                   # becomes $OMS_DATA of every command
scratch = "/scratch/me"           # becomes $OMS_SCRATCH
setup = "module load cuda"        # runs before every command, also Slurm's
tailscale = "nXyZ1CNTRL"          # its id there (or name, address), to show whether it is online
# network_policy = "tailscale_required"   # nothing new goes there but over Tailscale
notes = "A100s; long queue on weekdays"
until = "2027-03-31"              # nothing new is started after this day
enabled = true

[machines.lab.submit]             # without this table OMS submits no job there
max_gpus = 4                      # all jobs of OMS there together
max_hours = 24                    # each
max_jobs = 4                      # at once; every task of an array counts
partitions = ["gpu"]              # any when left out
account = "mylab"

[machines.lab.datasets]           # SET@VERSION and where it is there
"pdbbind@2020" = "pdbbind"        # in `data`, or from / or ~/

[projects.my-repo]                # by the name of the repository's directory
train = "lab"
benchmark = "local"

[projects.my-repo.results]        # what comes back by itself once a run has ended
files = ["out/*.json", "!out/tmp"]
max_mb = 20                       # of one run; a larger file stays there and is named
```

Logins are `ssh`'s business: host, user, key and jump host belong in `~/.ssh/config`. OMS asks for
no password, stores none, and cannot use a machine that wants a one-time code each time. Only
registered machines are contacted over SSH. Omitting `submit` blocks scheduler submissions,
not ordinary shell commands. Use `enabled = false` for inventory only.

**Finding them.** `oms machines --discover` lists the devices of your Tailscale network as
`tailscale status --json` on this computer names them: system, online or not, its id and which
registered machine it is. It connects to none of them, registers nothing and does not change the
configuration. Devices of people you share something with are only counted. The id stays the same when a
device gets another name or address. Where `tailscale` holds a name or an address, OMS remembers the id
that it first belonged to: a renamed device stays that machine, and one that takes over the
name does not become it. Commands to that machine are then refused until you write
the new id. Without Tailscale, or while it does not answer, all else works as before, and `ssh`
and its host keys alone decide.

**Adding devices to the inventory.** `oms machines --inventory` prints TOML for
new devices of your own, including offline ones. It asks the daemon afresh and
makes no SSH calls or configuration changes. Review the output and copy the
entries you want into `~/.config/oms/config.toml`. Each is pinned by Tailscale ID,
uses its Tailscale IPv4 address and has `enabled = false` and
`network_policy = "tailscale_required"`. Run it again when new devices join.
`--json` returns the same text as `toml`; an empty string means no suggestions.

It omits this computer, tagged, shared or unidentified devices, ambiguous matches,
and devices without a usable machine name, ID or Tailscale IPv4 address. It does
not expand SSH aliases: compare `--discover` before adding a second name for a
registered machine. `--ping NAME` checks the path, not SSH login or permission to
run work. Leave phones and other non-compute devices disabled.

**Which Tailscale is asked.** The one that `tailscale` in your `PATH` talks to by itself.
For another program or daemon, such as one you run without root, name it:

```toml
[network.tailscale]               # both optional; from `/` or `~/`
binary = "~/.local/bin/tailscale"
socket = "~/.local/run/tailscale/tailscaled.sock"   # given to each command as --socket=PATH
```

`oms machines`, `--discover`, `--inventory`, `--ping`, `tailscale_required` below and `oms doctor` all ask
that one. When it does not answer they say so and name it; no other daemon is asked in its place,
as the same name can be another device in another tailnet. A daemon of your own is asked only once
`socket` names it; `oms doctor --deep` says so where the usual one is silent and yours listens at
the socket above. `oms doctor` shows the program, the socket, the state and this device's id. OMS
never starts, stops or changes a daemon.

`--discover --json` also has `relay`, `cur_addr`, `last_handshake`, `rx_bytes`, `tx_bytes`,
`key_expiry` and `expired` of each device and how many troubles the daemon reports (`health`),
`null` where Tailscale does not tell. An idle device has a relay, no current address and an old
handshake, and is online all the same: OMS takes none of them for offline. `oms machines` says when
a machine's key has expired or does so within 7 days.

**Only over Tailscale.** `network_policy = "tailscale_required"` in `[machines.NAME]`, which
needs `tailscale` there, refuses a new command, job or code transfer before anything is sent unless
Tailscale, asked at that moment, knows the device, no other one has its name, and `ssh` goes to it.
Where that is comes from `hostname` in `ssh -G`: each address that this computer finds for it must be
one of the device's own in Tailscale. `/etc/hosts` or your network's name server may know a short name
as another computer; write the device's address or full name as `HostName` then.

A `ProxyJump` is refused, as another computer then decides where the name leads, and so is a
`ProxyCommand` other than `tailscale nc %h %p` by the same program (the `tailscale` in your `PATH`, or
`binary`) and `socket`. That one hands the name to the daemon itself. A daemon in userspace networking,
as one without root is, carries nothing else, so it needs it in `~/.ssh/config`. With the two settings
above:

```
ProxyCommand ~/.local/bin/tailscale --socket=$HOME/.local/run/tailscale/tailscaled.sock nc %h %p
```

Earlier runs are still followed, stopped and collected, and the machine can be looked at, under the
checks that hold without the policy. Host keys are checked by `ssh` as you have set it. There is no
other value. What you may look for as `ssh_only` is a machine without `tailscale`, and
`tailscale_preferred` is one with `tailscale` and no policy: Tailscale is asked, and `ssh` and its
host keys decide alone while it does not answer.

**Testing a route.** `oms machines --ping lab` explicitly sends up to five Tailscale pings
(two seconds each) to one uniquely named device of your own, even if `online` is false.
Use the name from `--discover`, not an SSH alias, address or device ID. This requires a fresh
Tailscale response, an untagged owner matching this computer and an unambiguous peer address.
It does not require registration, enable a machine, change ranking, send code or test SSH.
`--json` reports `online` separately from `result` (`pong`, `timeout` or `error`), the last
reply's `path` (`direct`, `derp` or `unknown`) and `latency_ms` if known. A path can change
between replies. A relayed pong still proves reachability, not permission to run work.

**What a machine has.** `oms machines lab` connects and shows system, processors, memory, GPUs, the
driver and the newest CUDA it runs, the CUDA toolkit (`nvcc`), programs, the room in `root`, `data` and
`scratch` and, with Slurm, the partitions, their free processors and GPUs, the nodes that are down, drained or
silent and the partitions that are closed, and your accounts. Behind a login node
its own hardware is named as that and not as the cluster's. What could not be read is
`unknown`, never 0; a GPU counts as free when no program computes on it, no run of OMS has
[reserved it](#reserve-what-a-run-needs) and at most 1 GB of its memory is in use. Of one that is
not free it says how much memory can still be reserved. The answer is kept: for a
minute another call does not connect again, `--refresh` does, and `oms machines
--refresh` asks every machine that may be used. When a machine does not answer, its last answer is shown with its
age, and load, free memory and free GPUs as they were `then`; the command then ends with
exit code 1. `fresh` in the JSON says which part still counts: hardware for a day, programs
for 6 hours, room for 5 minutes, the rest for a minute. `oms machines` alone never connects.
Inspection does not create `ROOT/.oms`. A `missing` root reports the nearest existing
parent's space when measurable; `uncreatable` means a file, link or permission blocks creation.
A writable parent is not a guarantee of quota or future access.

**After editing the configuration.** A running core reads machine and project settings
again when answering `machines.status`, `machines.jobs` or `machines.fit`. The HUD can
request status too. Invalid machine settings fail the query, rather than reusing old
limits. A status check can normally resume a held submission or fetch results. If a
machine's settings or this project's result rules differ from startup, the affected
runs show saved state only. Review the new settings before reloading OMS. This does not
restart workers, reload their provider policy or change existing grants. When adding the
first machine, reload Pi to expose the tool if it was hidden at startup.

Keep a machine's `host` and `root` as they are while something runs there. A run
belongs to the ones it was started with. Under others OMS asks nobody about it, as a
machine that does not know it would call it lost: it keeps its last state, and `attach`,
`--stop` and `--get` say what to restore. This holds also when only the `ssh` alias of
the same machine was renamed. Once a run has ended, `attach ID` fetches what is still
owed from the new place. OMS does not see that an alias in `~/.ssh/config` now leads
elsewhere; `tailscale` names the device itself. Which edits also stop
the timer from looking is under [When nobody looks](#when-nobody-looks). Runs started by an OMS without this
check are protected once you `attach` them.

If status fails, the HUD labels previously seen live jobs `saved only` and retries.
A job pinned to a Tailscale device stays unverified if you remove `tailscale`.
Restore its original stable device ID only after confirming the machine. Reloading
without a pin is not a way to transfer ownership. `attach --forget` removes the local
record, not the remote job; account for the job and its results first.

Watches, remote waits and goal checks recheck access before fresh observations.
Unattended result collection also checks the machine and project rules after waiting
for file locks and before opening a connection. A scheduler check can take time:
OMS reads the limits again before releasing or cancelling a held submission. These
checks don't interrupt existing connections or make editing a file atomic with SSH.

`oms machines` also lists the last ten runs of the project you are in: machine, how it ended, age,
the code (`the files here now` when nothing changed since) and where its results are here.
This comparison reads local Git metadata, falling back to a fresh snapshot for
ambiguous changes. It does not contact the machine or certify its current files.
`oms --json machines` has them as `ended`, beside registrations and `running`; `oms --json machines lab`
returns `facts` with one field for each thing above, and `description` with the lines of the text.

A project keeps its code off some or all of them in `.oms.toml`:
`deny_machines = ["lab"]` or `["*"]`.

## Running something there

```bash
oms machines                        # what is registered, what runs there, this project's earlier runs
oms machines lab                    # connects: hardware, programs, room, free GPUs by partition
oms machines --discover             # the devices of your Tailscale network, none of them contacted
oms on lab -- make test             # runs there, output and exit code come back
oms on lab --in ~/work/x -- ls      # in a directory that is there already, sends no code
oms on lab --submit -- --gpus=2 --time=4:00:00 train.sh     # what follows goes to sbatch
oms on lab --data pdbbind@2020 -- python train.py           # its place is in $OMS_DATASET
oms attach m6b1f…                   # waits for it, also after the connection broke
oms attach m6b1f… --get results     # fetches files here, each once, and prints their directory
oms attach m6b1f… --stop            # ends exactly this command or job
oms attach m6b1f… --forget          # drops only the record here, and gives up results not fetched yet
```

In Pi you just say so; the agent finds the machines, limits and commands in `oms_machines`.

**Retry a request after losing its reply.** Add `--request-id ID` to the
original `oms on` command before `--`, including for `--submit`. Use a fresh
non-secret token of 1 to 128 ASCII letters, digits, dots, underscores or hyphens.
Repeat the same invocation in the same directory. OMS returns the retained
run ID and outcome. Use `oms attach ID` with that run ID to recover output.
An uncertain Slurm submission is checked under the existing limits before any
held job is released. No retry submits a second job.

For scripts, `oms --json on hpc --submit -- --time=00:05:00 job.sh` returns a
receipt with `id` (OMS), `machine`, `job` (Slurm), `state`, `commit` and `tree`.
For a Slurm run started less than a minute ago, `oms attach ID` checks again after
15 seconds if the first read succeeded and the job is still live. After that, for
older jobs or on trouble, it waits a minute between looks. `--every SECONDS`
sets a fixed interval (1–3600) instead. Sessions share a machine's reading.

A successful submission is **not** a successful calculation. Run `oms attach ID`
to wait for the outcome, or let your Pi session be [told of it](#when-nobody-looks), before `oms --json attach ID --get PATH`. Fetching
while the job can still write yields provisional files or no match yet.

The key identifies one execution across projects in this OMS state directory.
A different command or destination with that key is refused. When sending
local code, the branch and snapshot must match as well.
The receipt lasts as long as the run record. Forgotten and pruned run IDs stay
blocked for seven more days. For an intentional new run use a new key. Existing
`--again` rules for simultaneous Slurm submissions still apply.

**Use project-relative output paths.** Run from `src/` here and a synchronized job starts
in `src/` there, not the login shell's directory. Its root is the assigned checkout under
`ROOT/.oms/NAME-…/trees/`, or the directory explicitly requested with `--in`. Keep the
machine's `root` stable. OMS sessions, unsandboxed background jobs and remote launchers
set `OMS_PROJECT_ROOT` and `OMS_ARTIFACTS` (the root's `artifacts/`); create the latter
only when writing a result. Add `/artifacts/` to the project's `.gitignore` for generated
files you do not want included in snapshots. Don't put datasets there. Use the machine's
`data`, `datasets` and `scratch` mappings instead. No automatic local mirror is implied.

The remote job or submission shell starts with `TMPDIR`, `TMP` and `TEMP` in that run's
private `ROOT/.oms/NAME-…/runs/ID/tmp`. These are defaults, not filesystem confinement:
commands, configured shell setup and Slurm export or node policy can override them.
Keep large temporary data on the configured scratch volume and remove it when finished.
Result patterns still start at the command directory. For collection, use a run-specific
relative path such as `out/$OMS_RUN/report.csv`. The controller retains its own state,
worker isolation and receipt paths; these are not additional project checkouts for editing.

**The code is the code here, as it is now.** Uncommitted changes are put into a commit of
their own, which no branch sees, and sent straight to the machine with Git. It runs in a clean copy of
that commit, so nobody's working tree there is touched and the record says which code ran.
New files Git does not ignore go along; those that look private, such as `.env`, stay and are
named. So does your edit of a tracked `.env` (also `.env.sh`) or key file: its committed text goes. Data,
environments and everything ignored stay where they are: use `$OMS_DATA`.
Submodules arrive empty and Git LFS files as pointers. The code goes over SSH to your machine only,
never through a hosting service. A project is known by the path of its Git directory: moved or cloned
anew, it begins without earlier runs and with a new copy there.

**Data stays where it is.** OMS copies none. `--data SET@VERSION` takes a dataset registered for that
machine, looks before anything begins whether it can be read there, and puts its place into `$OMS_DATASET` and
its name into `$OMS_DATASET_ID`. When the dataset has a file `VERSION`, its first line must be the version you
asked for, or nothing starts; an empty or unreadable one starts nothing either. Without that file the run is recorded as `version not checked`. For a Slurm job
the login node checks first and the batch node checks again before running the payload.
The same path and the OMS dataset variables must reach the batch node. Records and
benchmarks keep the name. Runs of the same commit with another dataset or version get another copy of the
code, so what a project prepares beside its code from one is not taken for the other.

**Check the execution environment.** Repeat `--require KEY=VALUE` to check the
command host or the allocated Slurm batch node before the work starts. Without Slurm
`gpus`, `gpu`, `vram_mb`, `cpus` and `ram_mb` [reserve](#reserve-what-a-run-needs) instead.

```bash
oms on lab --require program=g++ --require file=config.toml --require dir=vendor/pkg -- make
oms on hpc --submit --data samples@1 --require dataset=x --require results_mb=100 \
  --require gpus=1 --require vram_mb=8192 -- --gpus=1 --time=00:10:00 train.sh
```

`file` and `dataset` reject missing files and LFS pointers. `dataset=FILE` requires
`--data` and a relative path that resolves inside the selected dataset. For a file
elsewhere use `file=PATH`. `dir` expects a nonempty
directory. `scratch_mb` checks free MiB on `$OMS_SCRATCH` (otherwise `$TMPDIR` or
`/tmp`), `results_mb` on the current directory. In a Slurm job `gpu=MODEL`,
`gpus=COUNT` and `vram_mb=FREE` need Python 3 and a loadable CUDA driver and runtime.
They check the first COUNT visible devices (one by default) through the runtime.
A failed check exits 78 before the payload starts. The checks share a 30 second limit.

For Slurm these checks, including `--data`, run before the first command of a
sh/bash script (up to 1 MiB), or before a final `--wrap` command. Use `--option=value`
for batch options and load required modules in the machine setup so they reach the
batch environment. Script arguments and leading `#SBATCH` directives are preserved.
A multi-node job must still check the other nodes in its own steps.

**What a run prepares** can serve the next one. OMS keeps no such cache; a project does, in a directory that
outlives the copy of the code, such as `$OMS_SCRATCH`:

```bash
key=$({ echo "$OMS_DATASET_ID $SETTINGS"; cat prepare.py; } | sha256sum | cut -c1-16)
kept=${OMS_SCRATCH:?}/my-repo/$key
[ -d "$kept" ] || {             # whole or not there: a run that breaks leaves only its own .part
    part=$kept.part.$OMS_RUN; mkdir -p "$part"
    python prepare.py "$OMS_DATASET" "$part" || exit
    mv -T "$part" "$kept" 2>/dev/null || [ -d "$kept" ] || exit     # another run may have been first
}
python train.py "$kept"
```

The key holds all that changes the result: the dataset and its version, the program and its settings. A tried
example is [`tests/fixtures/compute`](../tests/fixtures/compute/README.md).

**Results come here once.** `attach ID --get PATTERN` fetches files of a run into
`~/.local/state/oms/remote/files/`, in a directory for each run (and for each time Slurm ran it), and prints that
directory. `oms machines`, `attach ID` and the agent say where they are, also without the machine. A transfer that breaks goes on where it stopped, a file gets its name only when it is whole and on disk, and
where Git is available at both ends its checksum must be that of the file there, including
files larger than 200 MiB. A size-only transfer stays labelled as such. A file that came is not sent again and never
replaced, also when another run has changed it there since: then OMS says so. The manifest beside the
directory (`.json`) names machine, size, time and checksum of each file, and under `provenance` the commit, dataset,
command, job, times and exit code of the run, also once its record is gone. With `[projects.NAME.results]` the log and
the files that match come by themselves once a run has ended: when `on` or `attach` follows it, when an open Pi
or the agent looks and finds it ended, and else by [the timer](#when-nobody-looks). What did not come then is tried again within 30 days of that end: after five minutes, then after twice as long each
time, until the machine has answered nine tries, 21 hours in all. `attach ID` begins them anew. A machine that does not
answer uses up no try. It is left alone for one minute, then for longer each time up to 15 (and up to a fifth more, so
that not everyone comes back at once), and for an hour after it refused the login; then one connection asks again, whatever
the number of runs with results there.
Files that were there before the run got its copy do not come. `$OMS_RUN` may stand in a pattern, and one with `!` leaves files out. That they do not come changes
nothing about the run: it keeps its exit code, OMS says what is missing, and `attach ID` tries again. Runs that used the same directory at the same time or since are named, as files may be theirs. Each repository has a 10 GiB automatic collection allowance. Explicit
`--get` still works when it is used up. Required files come first, followed by JSON, CSV and
error reports up to 1 MiB. `oms storage` shows each project's usage, remaining allowance
and largest directory for manual review. OMS deletes none of these files. All projects
still share the physical disk and its free space reserve.
Use `required = ["out/$OMS_RUN/metrics.json"]` alongside or in place of `files` for
exact paths relative to the command. Each must include the run ID variable and come
back with a matching checksum. Missing, changed, oversized or provisional files leave
collection partial. Even a manual fetch without a results policy records the tree of
the snapshot sent by OMS, after local-only changes have been excluded. Runs in a
pre-existing remote directory have no sent tree. The manifest includes project, submission, remote
timestamps and local file identity. OMS checks that identity including change time
before trusting a previous digest, even if the file size and modification time match.
Old manifests without that information require a fresh hash. If a required file
is lost or changed locally while its run record is retained, the original remote
copy is kept out of reuse. Move a changed file aside and use `oms attach ID` to
fetch it again, or explicitly give up recovery with `oms attach ID --forget`.

What you delete after the output was read does not come back by itself; `attach ID --get PATTERN` fetches it.

Each run gets a copy of the code (`ROOT/.oms/NAME-…/trees`) for itself: one that a run has
not finished with, whose output was not read here yet, whose named results are not
all here, or that holds a changed file or a new one Git does not ignore (Slurm's own
`slurm-JOB.out` aside), is never given to another run. Otherwise a copy of the same commit is used again with what Git ignores, such as
`target/` or `__pycache__`, so builds go on where they stopped; the code is sent only once, and
Git's objects are shared by all copies of a project, the files of each copy are not. As in any
checkout, a later run of the same commit may overwrite results that the project writes to an
ignored directory: keep those in `$OMS_SCRATCH` or in a directory named after `$OMS_RUN`. Before a new
copy is begun, OMS checks that the disk there has room for it.

Nothing there is ever deleted by itself, since your results may lie beside the code:

```bash
oms storage [--machine lab] [--project P] [--size]   # each copy: commit, age, who used it, how that stands
oms cleanup [--machine lab] [--project P] [--size]   # which copies may go, and why each other one stays
oms cleanup --yes                                    # removes those, and says which it removed
```

A copy may go only if OMS made it, its files are exactly those of its commit, and every run that
used it has ended and its output was read here (`on` or `attach` to its end; `attach --stop` shows
no output, so `attach` it once more). With `[projects.NAME.results]`, its named results must be here too, or
be too large to come by themselves; `attach ID --forget` gives up the rest and lets the copy go. One that holds only ignored files is kept and shown as such,
with its size under `--size`, for you to decide. A job has ended when Slurm no longer lists it, so
a requeued job keeps its copy; while the queue cannot be read, every copy with a job is kept. A job
that Slurm started again after its output was read, as when it was requeued, counts as unread
until you `attach` it again: `attach` and `jobs` follow it anew while it waits or runs, `attach`
shows how its last run ended, and once it has ended the accounting (`sacct`) says when it last
started and was last submitted (a requeue submits it anew). A start counts as after the read when
it is no more than ten seconds before the moment Slurm was asked for what was read. That moment is
the clock of the login node OMS reaches, the start the controller's: OMS assumes the two differ by
less than ten seconds (a wider gap can let a copy go too early), and a slow connection does not
matter. An output read before OMS kept that moment counts as unread until it is read again; if its
run's record is gone, so that it cannot be, `attach ID --forget` says that the read was complete and
lets the copy go (a later submit still keeps it). For the few minutes Slurm still
lists a job that ended, the queue names that submit first; until the accounting has recorded the
new run, a last row `REQUEUED` counts as run again too. If Slurm cannot be asked, `attach` says that what it shows may be of an earlier run, and
that does not count as read. While the accounting does not answer,
such a copy is kept; where it is switched off, nothing can tell, and the read counts. A run
still running or waiting, one whose state nobody can tell, a copy whose files Git cannot list
within a minute, a run started from another computer, results, checkpoints, edits, whatever OMS
did not make there, your own directories and a machine that cannot be reached are always kept,
and the same holds for giving a copy to another run. Just before it removes a copy, the machine checks its runs,
its commit and its files again under the lock that every start takes there, so a start and a
removal never meet; removing is Git's `worktree remove`, and the commits stay in the repository
there. Where that lock holds only on one computer (Lustre with `localflock`, NFS with
`local_lock`), starts and cleanups through different login nodes do not exclude each other: run
`cleanup` through the login node you start from.

**Damaged local records.** If OMS says it cannot check submission limits, stop
submitting and reconcile the named run with the scheduler, including held or
requeued jobs. A record with no readable identity can block other machines too.
Do not delete the directory, manufacture a `run.json`, or use `--forget` to clear
that error. Preserve the damaged state, recover the matching record from a known
good backup with writers stopped and check the job ID, machine and results before
resuming. If they cannot be reconciled, leave submission blocked.

**A broken connection is not a failure.** A command goes on there without the connection, and
`on` and `attach` take up the output where it stopped. If nobody can tell how something stands, OMS says
that. It never starts it again, here or on another machine. On Linux a timer keeps looking after you left.

### When nobody looks

On Linux with a systemd user manager, `oms on`, `oms attach` and an open Pi start a timer for
as long as something that you started or attached still runs elsewhere or has results to bring.
It is the one that [schedules](architecture.md#schedules) use. It asks each machine for all of
its runs at once, every two minutes, and then fetches their results one after the other.
It looks and fetches, and lets go of a [job that OMS left on hold](#slurm): it starts, cancels and
ends nothing, and asks no model. While a client follows a command, the timer leaves it to that client. When nothing is left the timer stops by itself.

```bash
oms schedule                              # `remote`: each run, when it is asked for next, or why not; `timer`: its unit
systemctl --user list-timers 'oms-schedule-*'   # the same from systemd
```

**A Pi session is told when a run that it started ends**, once and without asking a model to look: within
about three minutes of the end, and with the named results if they came within ten more. That message starts a turn,
also when the job was lost or somebody else cancelled it. It starts none when you stopped the run through OMS, on a login
that is not a verified subscription, right after a turn that you stopped, or for what was seen to end before the session was opened: then you see the message, and the
model reads it with your next one. If Pi is closed, the session is told when you open it again. An `oms on` or `oms attach` of that session
that shows the end itself takes the place of the message; one that was killed, or failed before the end, does not. A handoff
passes this on to the new session; `/new` and `/fork` do not. Nobody is told of a run from a terminal or from a Pi session that is not saved,
nor of the check of a goal, which the goal reads itself, and not of a run that nobody asks for any more, as below.
Without the timer it is an open Pi's own look at its project that sees the end.

To end it:

- for a run: `oms attach ID --forget`. That drops its record and gives up results that did
  not come. What runs there goes on.
- for a machine: `enabled = false`. Enabling it again follows its runs again.
- for now: `systemctl --user stop UNIT.timer`, with the unit that `oms schedule` names. The next
  `on`, `attach` or open Pi starts it again while something waits.

Nobody asks for a run once the machine's `host`, `root` or `setup` or the project's result
rules are others than when you started or attached it, until you restore them or attach it
again. Other edits, also to `until`, change nothing about it. A run is given up when its machine answers
for seven days after its last news without knowing it, or does not answer 700 times in a row,
about eight days. Its state stays as it was last seen, and `attach` follows it again. Runs of an OMS without
this timer are followed once you attach them.

The timer ends at a reboot, and at logout unless you linger. The next `on`, `attach` or Pi starts it again;
`oms schedule startup` does so at login, or at boot if you linger; at boot only a key that works
without your login's agent is of use. It logs in with the key agent of when it was started, and
never asks: a key that wants a password, a touch or a confirmation needs an agent that holds
it. Without systemd `on` and `attach` say that no timer runs; then an open Pi or `attach`
brings the results.

If the machine there loses power, a run on it is lost: OMS says so and starts nothing again. Slurm itself may run
a job again. Before a command starts, or `sbatch` gets a job, OMS has the copy and the files of the run written to
the disk there and waits up to 15 seconds for it; after that it says so and goes on. What your command writes is
not covered: a file from about the last half minute before the loss can be there with nothing in it, and it is
fetched like that, also as a `required` result. Look at the results of a lost run before you use them, or let the
command `sync` what must survive.

### Reserve what a run needs

Where no Slurm shares out a machine, a run that says what it needs has it for itself until it ends:

```bash
oms on lab --require gpus=1 -- python train.py          # all that is left of one GPU
oms on lab --require vram_mb=20000 --require cpus=4 -- python train.py   # shares a GPU
oms reserve --require vram_mb=20000 -- python train.py  # the same on this computer
oms reserve --require gpus=1 -- bash                    # keep one for yourself until you leave that shell
```

`oms reserve` becomes the command: its exit code, signals, input and output are the command's own. It works in
Pi's `bash`, also with `background: true`. It sees the reservations of `oms on` on that machine and the other way
round. A command within a reservation cannot reserve again: ask for all of it at once.

- `gpus=N`, `gpu=KIND` and `vram_mb=N` (each implies one GPU) choose the cards with most memory left and set
  `CUDA_VISIBLE_DEVICES` to their UUIDs. With `vram_mb` a card is shared when that much is left on each. Without
  it the run gets all that is left of a card that no other reservation is on; programs outside OMS may be there.
- `cpus=N` and `ram_mb=N` are counted against what the login may use. They limit nothing.
- What other reservations hold, a run waits for, first come first served and at most a day, and says for whom. One
  that waits for a GPU does not hold up work without one. For anything else nobody knows an end: too much, used
  by programs outside OMS, or not readable. That is refused at once with the reason and exit code 78.
- The run's own processes keep the reservation, so it ends with the last of them, however that ends, and also outlives
  OMS and its connection. A daemon that the command leaves behind keeps it too. OMS never ends a program for it.
- `CUDA_VISIBLE_DEVICES` of your login files or `setup` limits the choice when it has whole UUIDs, or numbers
  where there is one card or `CUDA_DEVICE_ORDER=PCI_BUS_ID`; otherwise the run is refused.

What to know about it:

- Only runs that say what they need are kept apart. Others count by the memory they use already, and
  one that starts a moment later can take what was free. A run that uses more than it said is not stopped.
- The checks of `file`, `dir` and the like come before the wait. Time spent waiting is not running time, and
  how long it was is not known afterwards.
- For a benchmark put it in front: `oms reserve --require gpus=1 -- oms bench NAME --metric M -- COMMAND`. The other way
  round its wait would count as the run's time, so OMS refuses that. A script that reserves in its middle is not seen.
- Reserved GPUs are not tried through CUDA: a broken CUDA installation shows as the program's own error. A card
  that is divided (MIG), a machine without `nvidia-smi` or `flock`, and a login node (there use `--submit`) are refused.
- `sudo` closes the lock and drops the environment, and a container gets neither, so the program sees all GPUs unless
  it is told. After `sudo` alone the reservation ends at once; here the shell keeps it:
  `-- 'sudo env CUDA_VISIBLE_DEVICES=$CUDA_VISIBLE_DEVICES PROGRAM; exit $?'`. For Docker:
  `-- 'docker run --gpus "\"device=$CUDA_VISIBLE_DEVICES\"" IMAGE'`.
- It needs `flock` on the file system of the home there. Runs of different users, or with different homes,
  do not see each other's reservations, only the memory in use.
- Many that wait look one after the other, each about every ten seconds. Where `nvidia-smi` is slow, a new run may be
  refused after a minute because others are looking.

## Slurm

OMS was tried with Slurm 19.05, 21.08, 23.11, 24.11 and 25.11. What a Slurm before 20.11 does not know, `--me` and separators of
fields, OMS words another way for it; versions between 20.02 and 20.11 were not tried.

A job is submitted on hold. OMS reads from `squeue` what Slurm made of all its options
(`#SBATCH` lines too), compares it with `[machines.NAME.submit]`, and then releases it. One
over a limit is cancelled before it starts, with the reason. That, and a job that
`--clusters` sent to another cluster, is all OMS cancels without being asked; a job that
somebody has released meanwhile is left alone. If nobody can check it, a job stays on hold
and `attach`, or the next look at that project's jobs, checks again, unless the machine may not be
used any more.

With no Pi open the [timer](#when-nobody-looks) checks such a job, as after OMS or this computer
stopped between `sbatch` and the release. A submission starts that timer before Slurm gets the job. It uses the same checks, and the `.oms.toml` of the directory
where you submitted it. It never cancels: what is over a limit stays on hold. `oms schedule` says why
one stays. What can pass, such as other jobs that fill the limits or a directory that is not there, is
tried again with each look, for seven days after the submission. All else waits for `oms attach ID`,
which checks it again and releases or cancels it: a time limit that is too long, a hold by an operator,
a job that cannot be confirmed, a refusal by Slurm, one that Slurm shows was free before, and one that you
submitted from outside a repository, or before OMS kept the directory.

Without you asking, OMS tries to release a job only once. If the answer was lost and the job is on hold
afterwards, you may have done that, or Slurm did as it came back from a power loss; then only `attach`
releases it. If OMS knew that it had released the job, `attach` and `oms schedule` only show the hold and name the
`scontrol release` for it; until then it counts for your limits, and the refusal of another job names it.

To keep a job from running use `oms attach ID --stop` or `scancel`, not `scontrol hold`. A hold of a job that OMS
still holds itself changes nothing in Slurm, and OMS cannot see it. If you release such a job and hold it again, OMS
leaves it alone where Slurm had begun to count its wait (`AccrueTime`) or a look saw it free. A hold right
after the release leaves no trace, and then the timer may still release the job.

The same command on the same code is not submitted twice while
the first one waits or runs, unless you add `--again`; nor while `sbatch` gave no answer and
nobody can tell whether Slurm has the job. That takes three looks at a queue without it, the first
no sooner than five minutes after the submission.

Use OMS run IDs to bind an explicitly submitted successor to a predecessor.

```bash
oms on hpc --submit --after afterok:"$prepare" -- --time=00:10:00 train.sh
oms on hpc --submit --after aftercorr:"$train" -- --array=0-7 --time=00:02:00 evaluate.sh
oms on hpc --submit --retry-failed "$train" -- --time=00:10:00 train.sh
oms on second --submit --after verified:"$train" -- --time=00:02:00 summarize.sh
```

On one cluster `afterok`, `afternotok` and `aftercorr` use native Slurm dependencies.
These follow Slurm's batch exit rules. To require successful step accounting and
verified results, use `verified` once the required files have arrived. This check also
works between machines. It does not transfer data to the successor.
`--retry-failed` requires the same project, code and dataset and a completed failed
array with full task records (at most 20 retained rows). Omit the array option.
OMS supplies just the failed indices, skipping cancellations and successes.
Requeued, uncertain or already retried attempts require inspection first.
All new submissions still pass through the same hold and resource checks.

**Resume an interrupted calculation.** A single-job program that explicitly
supports resume can include one `out/$OMS_RUN/checkpoint.json` in the project's
`required` results. Alongside its application state the file (up to 64 KiB)
must contain `resume: true`, a `checkpoint_id`, an integer `step`, and short
string fields `input_fingerprint` and `settings_fingerprint`. The program must
validate those fingerprints against its inputs and read the state when
`OMS_RESUME_CHECKPOINT` names a file.

After `attach` confirms TIMEOUT or PREEMPTED, repeat the same submission with
`--resume-from ID`. OMS confirms the attempt again, checks the code, dataset and
command, and refuses unknown or requeued jobs. The batch node verifies the original
checkpoint's content before starting. If cleanup removed it or another run
changed it, the payload will not start. Two explicit resumptions at most are
allowed, each requiring forward progress. Their time limits must fit the
machine's `max_hours` after deducting prior measured execution. OMS never
automatically resubmits on OOM, a command failure or a connection failure.

For a held job on this cluster or an explicit `attach --stop`, a saved number or an
accounting row alone does not authorize release or cancellation. OMS checks the live
queue for the job, a submit time and a working directory within the recorded remote
worktree. Conflicting rows or a working directory outside it (including `--chdir`)
can prevent control. A job that left its copy with `--chdir` is followed if OMS saw it right after it submitted
it; if not, nobody can tell it from another job of that number, and it ends as `lost`. The queue lookup and the action are not atomic.

These limits stop mistakes. They are no wall: whoever may run commands as you can run
`sbatch` as well. `on` without `--submit` refuses commands that name `sbatch`, `srun` or
`salloc`, and Slurm's own limits for your account always count.

OMS looks at its jobs with one connection and one `squeue` per cluster, at most every two minutes
while any of them lives, once for all sessions, and not at all otherwise. A submission that got no answer
takes a connection of its own to settle. A job `squeue`
has forgotten is looked up in the accounting; without accounting it ends as `lost`, not as
failed, and while the accounting is out of reach it stays open. One that only the accounting still
shows as waiting or running, as after the loss of its node, does neither: after three such looks in a row
it ends as `lost`, and a result that comes later still counts. Only looks at least a minute apart count there. If
Slurm gave its number to a later job that OMS submitted, it is `lost` at once, and that job's result is not taken for its own. Until then a new job stays on hold beside
it, and `attach` or the timer looks again and releases that one. Of a failed job `attach` shows the end of its
log and of its error file, when `--error` gave it one. For an array, OMS
remembers observed task indices across restarts, even when the display retains only
20 rows. A new or duplicate task cannot stand in for a missing one. Even a failed
task cannot establish that its missing siblings ended. While `squeue` still lists
only part of a known array, OMS has not yet asked `sacct` about the rest. Those
partial listings do not count toward the three uncertain readings that mark a
job `lost`. For retained rows, a terminal result with an older submit time for
the same task cannot confirm how a requeued attempt ended. If accounting catches up, `attach` can recover a
definitive result for the same recorded submission time and working directory.
Older attempts or missing timestamps don't qualify. This explicit check does not
resubmit work or replay a scheduled follow-up. To bound memory, OMS cannot
confirm success for an array above 16,384 tracked tasks or an unreadable range.
It cannot identify tasks the scheduler never showed. Older records contribute only
their saved count and whatever task indices they still contain. A nonzero exit or signal contradicts
`COMPLETED` and counts as failure. OMS shows why a job is waiting, not a start-time guess.

A successful batch script alone cannot establish success. For a completed job
OMS asks `sacct` for the batch exit, `DerivedExitCode` and the steps in one query
for all relevant job IDs. It matches the task, submission and working directory.
Missing step accounting leaves the outcome uncertain. A failed step fails the job,
even when a script ends with a successful command. If a particular `srun` step may
fail, specify its numeric index with `oms on lab --submit --optional-step 2 -- job.sh`.
The exception applies only when the accounting identifies the failed step and no
required step failed. It never excuses a failed batch script.

### All your jobs

```bash
oms jobs                            # every Slurm machine: what runs, waits, and ended in 24 h
oms jobs --machine lab --failed --since 7d
oms jobs --gpus 2 --gpu-type a100 --hours 4   # where such a job could go
oms jobs --cpus 4 --build-cache build/CMakeCache.txt   # check the next remote copy
oms jobs --gpus 2 --gpu-type "RTX 2080 Ti,A100"   # in order of preference
oms jobs --cpus 16 --memory-gb 64 --data pdbbind@2020   # also your machines without Slurm
```

These are all of your own jobs (`squeue --me -a`, so also in hidden partitions, and `sacct` for no more than the last 7 days),
also those that OMS did not submit, by machine and number: the same number on two clusters is two
jobs. OMS only reads them. It never cancels, holds, releases, requeues or submits a job it did not
submit, and never takes one over. A job of OMS shows its OMS id, but only while Slurm shows it
in the directory it was submitted from and not submitted before OMS began it: Slurm gives a number
again once its job is gone. `attach --stop` cancels nothing else, and nothing after the job ended. That Slurm
took the cancel stays in the record as `stopping`, as the job can go on for a while; a login of
[`oms web --control`](web.md#letting-it-act) stops one in the same way. Only the queue names a
job's log file, and only for a few minutes after its end; a cluster without accounting shows no
ended jobs and says so.

All machines are asked at once, each for at most 20 seconds (15 for the agent): the rest is shown
while one is slow, with what it said last. An unreachable machine says nothing about its jobs.
`oms jobs` always asks anew, also a machine that failed a moment ago. What it reads, the agent
shares with every session for a minute (15 seconds when the agent is asked), and the agent leaves a
machine that failed alone for one to fifteen minutes. `--since` counts in whole hours. Nothing asks
by itself: no HUD frame and no timer, only you or the agent, through `oms_machines` with `clusters`. An `until` that is over, or
`enabled = false`, keeps a machine out of both views.

`--gpus` (with `--gpu-type`, `--vram-gb`), `--cpus`, `--memory-gb`, `--hours` and
`--data SET@VERSION`, together or alone, rank candidates, not reservations: clusters and your
other machines. Machines ruled out by the project, `[machines.NAME.submit]`, another version of the
dataset, one registered nowhere, or existing OMS allocations are not contacted.
A job must fit one node of a permitted partition that is up, with its GPUs, processors and
memory together, the most that the partition gives of a node, and the time limit. Where all such nodes are
down, drained or reserved, the answer is `unknown`. OMS does not add up nodes or overlapping partitions or treat
different models on one node as the same GPU. On a machine without Slurm, what is in use now does
not count, and a `scratch` or `data` that is missing is named. It lists potential fits first, then unknowns,
then exclusions. Within a tier it prefers enough free now, then a machine
whose data was checked, then one where it is only registered, then GPU preference,
a requested build cache marker, free GPUs (or processors) and finally machine name.
For placement, CPU totals and the smallest memory size describe only nodes that can hold
the request, after per-node partition limits. The unrestricted inventory can be larger.
A busy partition may still fit later.

`oms jobs --cpus 4 --command 'python report.py'` (Pi `oms_machines`
with `command`, JSON-RPC `machines.fit`) asks about the **same shell line** on
the tree OMS would send from this subdirectory. It does not run or send the
line. Use the literal stored spelling, including quoting. For a Slurm line
beginning with a dash, use `--command='--cpus-per-task=4 job.sh'`. Do not
include secrets. Blank, multiline, redacted or possibly truncated input is
refused. The filter changes the historical example, not eligibility or order.

Without the filter the latest project run is still shown. With it, an
unrelated recent command no longer hides the earlier one. If the latest
matching attempt failed, was cancelled or was interrupted, `latest_failure`
keeps its ID, status and exit if known. The example can be an older matching
success. No matching observation means no example, not zero cost. The query
requires a Git repository. If no record could match, it skips the snapshot.
Otherwise a clean checkout uses `git status` and a HEAD recheck. For changes,
OMS computes the filtered Git tree. This may write local blobs and trees but
does not make a commit just to compare history. Adding `--build-cache` needs
the transfer commit only if at least one machine passes the initial eligibility checks;
both checks share that snapshot. None of these comparisons
authorizes sending files, submitting or resuming a job.

The filter checks the recorded device ID, checked dataset, result policy,
command and snapshot. It excludes explicit remote directories, changes there
and runs with extra requirements. For Slurm it requires a single standalone
task, not a dependency, checkpoint resume or optional-step run. It checks the
selected GPU preference, GPU count, fitting partition, account restrictions,
time cap and specified CPU, RAM and time counts. Only exact `G` or `M` memory
spellings are recognized. Unknown or incomplete receipts can be excluded,
including a failure with no recorded host or Slurm row. Historical resources
on plain SSH, the current physical host, software setup, cache hits and
available GPU memory are not established by a command match.

`--build-cache FILE` (Pi `build_cache`) checks for a readable, nonempty, ignored
file relative to the repository root, not a directory or symlink. OMS computes the
snapshot it would send, without sending code. Only when requested, an extra SSH
check looks in the first copy the next run could reuse, accounting for `--data`,
active runs and unread results. It checks remote machines only, never reserves a
copy and never reads the marker contents. The JSON field `build_cache` is omitted
when unknown. A hit is evidence of a prior build, not a guarantee that its outputs
are current or that the next run will get the same copy.

Unless one machine is named, this computer joins the comparison as `(local)`, by the same
CPU and GPU probe. A CPU-only comparison skips GPU inspection. Local dataset
availability stays unknown. Where the project ran before, JSON includes `timing`: its
`example` identifies the previous successful run used for the comparison. Phase times are observations, not an estimate or an
end-to-end total. OMS measures snapshot preparation and the Git push here, and
the last complete automatic result collection for that attempt (including retries
within that call). A manual `attach --get` is not an automatic collection. The
controller records milliseconds. `timing.preparation_ms`, `transfer_ms` and
`collection_ms` preserve those readings. The older `_secs` fields still round
down. For example, `transfer 399ms` and `transfer 0s` both have `transfer_secs: 0`;
only the second has `transfer_ms: 0`. A zero reading doesn't rule out work
below the clock's resolution. Missing or unsafe millisecond integers stay
unknown. Queue and execution come from remote observations in whole seconds;
OMS does not invent millisecond readings for them.

`timing.history` is about that example, **not** a forecast for a new job.
It includes the latest launch timestamp and up to eight successful runs of the
same command, tree, subdirectory, machine, project, checked dataset (if any),
requirements and result settings. The comparison keeps the ordered `files`
(including `!` exclusions), `required` and size limit **before** expanding
`$OMS_RUN`. Fetch and verification still use each run's expanded paths. Older
records without these rules are compared literally, not reverse-engineered.
Slurm comparisons require one complete task and matching account, task index
and reported allocation fields. Redacted or possibly truncated
commands are excluded. Each phase shows its own sample count; its observed
min/max in seconds is null below three readings. With three or more samples,
controller phases also include `range_ms`. Text uses milliseconds for positive
subsecond values and ranges starting below one second unless both ends are
zero. Do not sum these ranges.
`phase_sum_secs` instead adds the five measured phases of one run, combining
controller milliseconds before rounding down. `history.phase_sum` ranges over
such sums only. Missing any phase (including a collection receipt), multiple
tasks or overflow leaves the sum unknown. So does a run that reserved something: how long
it waited there is unknown, and so is its queue phase. The sum misses intervening waits,
earlier Slurm attempts and any separate validation step.

`through_collection_ms` is a separate **wall interval**, not another phase.
It runs from entry to the controller's remote start operation (before project
checks and snapshot preparation) to the first complete automatic collection
for the current attempt. Both endpoints use the controller's wall clock. It
includes retries, earlier attempts after a Slurm requeue, and time until
someone checked for results. Attaching the next morning can add hours. A
later repair of lost files does not move that first endpoint. `collection_ms`
continues to describe the last complete automatic fetch. Neither timestamp
is the user's prompt time or a separate application-level verification.

A missing or mismatched receipt, uncertain Slurm attempt, missing clock or
inconsistent ordering leaves the interval unknown. A longer repair can also
make the clocks inconsistent. Not every clock adjustment can be detected.
`history.through_collection` uses the same eight-run limit and minimum of
three observations for a range. The range may include both single starts
and retries. Do not add this interval to the phases or use it to estimate
machine speed. None of these measurements changes placement order.
A matching hostname or allocation is not proof of the same node, load,
software environment or cache state. Missing history does not change eligibility.
The CLI and Pi show timings alongside the first three candidates, including a
machine requested by name. Pi's structured fit retains the same observations
as CLI JSON. The comparison reuses the existing records, not an extra SSH call.

The line of a machine that is not ruled out also has your `notes`, the project's use of it and the last run
of this project there with how long it took; without Slurm also the room in `root` and `scratch` and the commands of
OMS that run there now, whose GPU use may only begin; GPU memory that they reserved is
counted, processors and memory are not. OMS estimates no waiting or running time.

`--gpu-type` accepts a single kind or up to eight comma-separated alternatives in
preference order. OMS tests each kind independently on the same reading. It never
adds together the available cards of two alternatives to satisfy the requested count.
With `--vram-gb` a card without Slurm counts as available when that much of it can still be
[reserved](#reserve-what-a-run-needs), also beside a program that uses the rest. Without it only a
free card counts, though a reservation without `vram_mb` would also start on what is left of a used one.

A missing reading, incomplete job array, or unverified allocation on a
configured account cannot establish eligibility. The free count is conservative
when usage cannot be attributed to a model. A queue snapshot does not predict
wait time or establish GPU memory or environment compatibility.
Slurm decides when a job starts. This lookup submits and cancels nothing, and copies no data.

Where something runs decides how long it lives:

| | ends with |
|---|---|
| Pi's `bash` | the command |
| `bash` with `background` | Pi |
| the same with Pi in tmux | Pi or the workstation, not the terminal |
| `on` | the machine's restart |
| `on --submit` | Slurm |

## Comparing runs

`bench` ties a number to the code that gave it and sets it beside the earlier ones:

```bash
oms bench throughput --metric ligands_per_second -- make bench   # runs here, records, compares
oms bench loss --metric loss --lower --from m6b1f…                # a command or job that ended elsewhere
oms bench throughput        # the records, newest last; --json too
oms bench                   # every benchmark of this project, with its latest value
```

The output goes through as it is, and the exit code is the command's. The number is the last one
after the name, as in `name: 12.5`, `name = 12.5`, `name 12.5` or `"name": 12.5`. Without one, or
with `nan` or `inf`, nothing is compared and the exit code is 1. The same goes for a printed
number cut off after an exponent sign (`1.2e-`) or a nonzero value too small to represent
(`4e-999`). Neither is recorded as a result. A failed command is recorded
without a value. Each record holds the repository, the command, when it started, the machine and
computer, the directory there and the Slurm job, the commit with the number of files that differ
from it, and the tree of the files as they were. `--from` reads the end
of the output as `attach` does; a job that left no output file says so.

Conditions are optional. `--set KEY=VALUE` gives them by hand, and `--meta FILE` reads a JSON
file the command writes once it has ended. That file can hold the metric, at the top or under
`metrics`; its number is used before the output's. OMS reads these conditions at these paths only,
since a metric at the top may share a condition's name: `dataset.name`, `dataset.version`,
`dataset.split`, `dataset.fingerprint`, `hardware.gpu_model`, `hardware.gpu_count`,
`hardware.cpu_model`, `hardware.cpu_count`, `runtime.cuda`, `runtime.driver`, `runtime.precision`,
`runtime.compiler`, `runtime.dependencies` (a version or fingerprint), `configuration.seed`,
`configuration.batch_size` and `configuration.evaluation_budget`. `--pick KEY=a.b.c` takes any
other field. Values are compared as text, with case ignored. A file that is empty or cut off, has
`NaN` in the metric or a condition, or that the run did not write (its time, size and inode are
as before), gives no value, no conditions and exit code 1. With `--from ID`, FILE is what came
of that run, by itself or with `attach ID --get FILE`, named as it is there, or by its path here. Its
number counts when the path there names the run, as in `out/$OMS_RUN/`: another run, or you, may have
written any other file. An owned report's number takes precedence over a printed
number for both single and multiple metrics. `value_source` in JSON and CSV
identifies the accepted number as `report` or `output`; old rows and missing
values have no source. For a report without ownership only its conditions count,
and OMS says so. A file that changed here since it came is not read.
When importing a clean remote checkout, OMS uses the stored sent tree even if
Git has pruned the temporary snapshot commit locally. Without a recorded tree
or locally resolvable commit, the tree is unknown. Older imported rows may
contain the commit ID instead; reimport them before comparing by tree.
Reading the same run, attempt and metric again replaces its record. Requeued
attempts retain separate measurements.

Repeat `--metric` to read several values from one JSON report (at most 32 metrics
and 16 MiB). Each takes `NAME[:lower|higher[:UNIT[:speed|quality]]]`. For example,

```bash
oms bench training --metric execution_ms:lower:ms:speed --metric accuracy:higher::quality \
  --meta out/report.json -- make bench
```

When recording with `--json`, stdout contains an array of the measurements
just attempted, including partial rows. Both command streams and diagnostics
go to stderr. Check the exit code before accepting a measurement.

All rows share a local measurement ID or a remote run and attempt. OMS reads the
report once and saves the batch atomically. A missing value marks the batch
`partial` and exits unsuccessfully. Printed output cannot fill a missing batch value.
The optional `mlflow_run_id` is a reference only and makes no network request.

Each new row lists `expected_metrics`. OMS checks the full measurement before
filtering it. Incomplete results keep their readable numbers, but cannot win a
comparison, enter the Pareto set or trigger a regression watch. The latest
incomplete reading is not silently replaced with a previous one. Explicit JSON
comparisons keep the `passed` boolean and distinguish `passed`, `failed`,
`incomparable` and `insufficient_evidence` in `status`.

Within a project the benchmark name, run ID and attempt identify one measurement.
Re-import all metrics together; a failed retry cannot overwrite a good batch.
The 1,000-row limit evicts entire oldest measurements, so the retained file can
be shorter. Old single readings without run IDs still work. For identified runs
without a metric list, OMS cannot prove completeness: inspect the raw values or
re-import from the original report rather than using them as a baseline.

```bash
oms bench training --where experiment=trial-2 --where seed=7 --json
oms bench --where machine=lab --where metric=execution_ms --csv >runs.csv
oms bench training --baseline "$before" --candidate "$after" \
  --target execution_ms=gain:10 --target accuracy=min:0.9 --target accuracy=tolerance:0.001
```

The current repository limits every search. Linked worktrees share its history and
`source` identifies the directory that requested a measurement or import. Separate
clones have independent histories. Use repeated `--where KEY=VALUE` for `project`,
`source`, `run`, `attempt`, `experiment`, `commit` or `tree` prefix, `machine`,
`dataset`, `dataset_version`, `seed`, UTC `date` (YYYY-MM-DD) or `metric`. JSON
includes the local result manifest path when available. CSV writes matching
measurements to stdout.

After moving or recloning a repository, use `oms bench training --history-from /old/path/to/repo --json`
with the former absolute root (the directory that contained the main `.git` directory, not a linked
worktree). It need not still exist. For this query only, OMS includes measurements recorded there
whose commit objects are present here. This does not establish identical files: check the recorded
`tree`, `source` and conditions. A shallow clone may omit rows. Nothing is imported, no remote
checkout or job changes owner, and no name or origin URL automatically links projects. Use the
same flag with filters, CSV or an explicit comparison, never with a recording command.

For an explicit comparison use the run identifiers printed by `oms bench NAME`.
Append `@ATTEMPT` for a requeued job. Every metric must be present, comparable
and measured under matching seeds. A gain is a percentage in the metric's preferred
direction. Floors (`min`), ceilings (`max`) and tolerances use the metric's units.
The default permits no loss on any metric. A failed target, a different seed or
an incomplete batch gives an unsuccessful exit status.

To require multiple seeds, give one complete measurement per seed on each side.
Order does not matter. For example:

```bash
oms bench training --min-seeds 2 --baseline B1 --baseline B2 --candidate C2 --candidate C1 \
  --target execution_ms=gain:10 --target accuracy=min:0.9 --target accuracy=tolerance:0.001 --json
```

This is a strict gate, not a statistical test. Each side must use one recorded
tree and consistent metrics and conditions. The seed sets must match exactly,
with a known evaluation budget, and every pair must meet every target under
the usual hardware and quality checks. Missing, duplicate or too few seeds
withhold the verdict (`insufficient_evidence`), not a regression. At most 32
seeds per side. Repeated trials on one seed do not count as distinct seeds.

```bash
oms bench docking --metric auc --kind quality --meta out/results.json -- python eval.py  # out/ is ignored by Git
oms bench speed --metric ligands_per_second --kind speed --set gpu_model=A100 \
  --set gpu_count=1 --set precision=bf16 -- make bench
```

For example, “compare the docking results across seeds, but keep different
budgets apart.” Keep the project's own report and export a small JSON summary.
Use the fields above for dataset, split, seed, hardware, batch size and evaluation
budget. Map other settings, such as search method, scoring function, ligand
count and exhaustiveness, with `--pick` or `--set`. Keep Top-1, Top-5, Top-10,
RMSD, throughput, runtime and peak memory as separate metric keys, not conditions.
Name one metric per reading; `--lower` reverses the direction for errors, time or
memory. A local JSON report may include top-level `experiment_id`,
`parent_experiment` and `artifact_id` strings. These are references, not
conditions: the JSON history keeps them without changing the comparison.
Use public labels of 1–64 ASCII letters, digits, dots, underscores or hyphens,
starting with a letter or digit. Keep paths, URLs and credentials out. Unusable
labels are dropped. With `--from` they count where the number of the
report does. OMS neither fetches artifacts nor verifies that two producers
assigned unique IDs. The same pattern
works for any project with a JSON export. OMS does not import a tracker database,
interpret arbitrary CSV/Parquet or infer completion from a metric alone. Mark
intermediate snapshots with top-level `final: false` or `status: "partial"`.
Running, pending, interrupted, incomplete, failed, cancelled, timeout and
out-of-memory statuses are also rejected. Other formats need a producer that
exits nonzero on failure. New failed records retain a category (`command failed`,
`invalid report` or `missing metric`), not the original output.

For a quality metric with positive whole elapsed seconds, the Pareto line shows
trade-offs between the number and the time taken. It needs at least two successful
comparable readings in retained history, with identical recorded conditions,
including seed, precision, GPU count and GPU model (CPU model for zero GPUs).
Conflicting Slurm allocations are excluded. Equal points appear once. Of the
points not beaten on either dimension without losing on the other, it shows the
first five by duration and counts the rest. These are individual readings, not
confidence bounds or a claim about unrecorded hardware or runtime settings.

Each earlier run is judged against the new one as `comparable`, `partially_comparable`,
`incomparable` or `unknown`, and the reasons are listed:

| `--kind` | must be the same | ignored |
|---|---|---|
| `speed` | GPU model and count, precision; with `gpu_count=0` the CPU model. Batch size, CPU model, dataset, version, fingerprint, split and evaluation budget count when either side has them | the machine |
| `quality` | dataset, its version and split, evaluation budget. A fingerprint counts when either side has it | GPUs, CPU, CUDA, driver, the machine |
| none | every condition either side has, the machine and the computer | |

OMS records short unit labels printed with the value, such as `ms`, `s` or `%`.
It does not convert them. Two different labels are `incomparable`; a label
on only one side makes the comparison `unknown`, including when an older record
lacks that field. Two unlabelled readings can still compare. Unit detection is
heuristic: use `--set unit=...` consistently for ambiguous output. Explicit unit
labels are case sensitive. For two values printed with `%`, a change from 80%
to 84% is +4 percentage points and a relative increase of 5%. With a zero
baseline there is no relative percentage.

A missing required condition makes the result `unknown`, never the same.
That includes `unknown`, `n/a`, `?`, redacted values and values near the
record limit, even if both sides show the same text. An optional condition
with such a value allows at most a partial comparison. A redacted or possibly
truncated command cannot establish a match either. A UTF-8 prefix may end
three bytes short of the cut, so the last four sizes up to the 200-byte
condition and 500-byte command limits are ambiguous. Use short identifiers
and commands when you need matched repeats.

For a job read with `--from`,
the GPU count and kind Slurm gave it on its compute nodes, as `a100`, stand for `gpu_count` and
`gpu_model` when none is given, never what the login node has. Rows of the job that disagree leave
them unknown. A value given with `--set` or `--meta` wins, and one that differs from Slurm's is
named. Any other condition that differs makes the result `partially_comparable`. Runs with no kind
and no conditions need the same command, machine and computer, as before; two jobs, whose computer
Slurm chose, need a GPU model on both.

The same files under the same conditions are repeats. For this code and for the latest other code
that can be compared, OMS gives n, mean, median, min, max and standard deviation, and how much
the means differ. Descriptive statistics count every run. When seed sets differ
or repeats are uneven, the comparison instead weights each shared seed equally.
Without a match between labelled runs the comparison is at most partial. Partial
comparisons say higher or lower, never better, worse or best.
With seed labels, “best so far” ranks individual observations only on known seeds shared by
both versions. Without seed labels, the original comparison of individual observations remains.

“Did the change help on the same seeds?” For comparable groups with repeats on both sides,
OMS also averages runs within each known seed, then gives each **shared seed** equal weight.
It shows this code versus the earlier code and counts better, worse and tied seeds using the
metric's direction. Signed differences are **current minus previous**, in the original
units even when smaller is better. The first ten seed differences are listed; the count,
mean, median and sample standard deviation (at least two pairs) use all pairs. Differences
within floating-point roundoff count as zero. If even one difference is out of range,
OMS withholds the difference summary rather than discarding that seed. A missing,
redacted or possibly truncated label cannot establish a pair. Running an easy seed
more often can raise the overall mean even if every matched seed got worse.

With 6–100 shared seeds OMS also reports a two-sided, distribution-free confidence
interval for the **median paired difference**, not the pooled mean or the probability
of a win. Coverage is at least 95% if the recorded seed differences are independent,
representative draws from the same population. OMS cannot establish this: seed labels
are exact strings, not proof of independence. Don't interpret the interval that way
for hand-picked seeds or repeated looks chosen by their results. The endpoints are
the k-th smallest and k-th largest differences, with the largest k satisfying
`40 × sum(binomial(n, i), i = 0..k−1) ≤ 2^n`. Fewer than six pairs cannot meet the
coverage bound; above 100 the exact integer calculation is omitted, not subsampled.

A run read with `--from` whose files are not the ones here now is flagged, and so is a run whose
commit is unknown. New private files that `on` leaves here, such as `.env`, are no part of the code's
identity; your edit of a tracked one is part of it for a run here. The listing marks the runs of the
files here now. Keep result files ignored by Git: any other untracked file in the repository is part
of the code's identity.

## Your own configuration files

OMS changes no settings of a server and needs nothing on a client but `ssh`. To have the
same shell, tmux and SSH entries everywhere, use a tool made for that, such as
[chezmoi](https://www.chezmoi.io), with a private repository. It may hold `~/.ssh/config`,
`~/.config/oms/config.toml` (only the workstation needs that one), and the files of your shell
and tmux. Keep out private keys, the logins of Codex, Claude and other providers, and
`~/.local/state/oms`, which OMS writes while it runs and which means nothing on another
computer.

## States

| | |
|---|---|
| `registered` | nobody has connected yet |
| `available` | the last connection worked |
| `offline` | Tailscale has not seen it since, and nothing connected after that |
| `unreachable`, `login_required` | what `ssh` said last |
| `expired` | `until` is over: nothing new starts, existing jobs can still be followed |
| `disabled` | `enabled = false`: no new starts or automatic probes; use explicit `attach` for an existing job |
| `archived` | no longer in the configuration; the records of what ran there stay |
