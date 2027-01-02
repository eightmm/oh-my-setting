# Endurance run

`scripts/soak.py` drives the real `oms serve` over its RPC for a day, with fake
providers. Nothing else starts it: not the gate, CI or a hook. It needs Linux,
Python 3.11 and Git, and no package. The gate checks only its verdict, for one cycle
with a stand-in core (`tests/soak.py`).

```bash
cargo build --release --locked
scripts/soak.py --binary target/release/oms --seconds 86400 --interval 60 >soak.jsonl
```

`--seconds` is monotonic time (default 86400) and `--interval` the time from the
start of one cycle to the next (default 60). A cycle takes about 3 seconds; one that
takes longer than the interval counts as an overrun, and the next begins at once. For
a smoke, use `--seconds 20 --interval 5`.

**What it can reach:** each run makes one temporary folder with a private HOME, XDG
folders and repository, and copies of the binary and `tests/fake/provider.sh`. The
environment is built from nothing, so no key, login or agent socket is passed on. PATH
holds only links to the fakes and a few system tools: no provider CLI, `ssh`, `gh`,
`curl` or `systemd`. This is not a sandbox: the processes run as you, and the network
is not cut off.

**Each cycle checks**

- the active goal: same id and turn count, one more turn; every tenth cycle it is met
  by a run of its command and a new one starts
- a reminder made due at once, acknowledged with `delivered`; and one left to the real
  clock, a minute ahead
- three workers at once, a duplicate request that joins its twin, and a queued one
  cancelled before it reaches a provider
- a timeout that leaves no process behind, and a provider CLI that crashes
- a write run: its patch is kept and would apply, the repository is unchanged
- a second core killed while its worker runs: its provider place and its request come
  free, the next core settles the run as interrupted and no orphan is left
- the exact number of model calls, one end notice per run, and no process or worktree
  left over; calls and notices once more after the wait for the next cycle, so that none
  comes from an idle or restarted core
- no panic of any core, those that are killed or stop included: it may end only a task,
  and the core goes on

In the first cycle and every 50th after it, the main core is replaced, by a normal
stop and by `SIGKILL` in turn, while a goal is active and a reminder is unacknowledged.
In between it lives on, so that a leak can show.

**Output:** JSON lines, without paths, tasks, worker text or environment values.

| `type` | Holds |
|---|---|
| `start` | SHA-256 of the binary and the arguments |
| `sample` | after each cycle: the main core's RSS, CPU, open files and threads, and the HOME's disk use, runs and slot files |
| `failure` | the cycle, a code, and numbers or protocol words |
| `summary` | `status`, times, how often each check passed, `not_covered`, the first 20 failures, peaks and the cleanup |

CPU counts from the start of the current core (`core` changes with a restart). A core
that grows by 256 MiB, 32 files or 64 threads over its first sample fails the run, as
do 512 MiB on disk or more than 64 slot files. These limits catch a runaway; a slow
leak has to be read from the samples.

Before setup the runner checks subreaper support, PID namespace, `/proc` child
visibility and pidfd access on a live child. A missing prerequisite gives one
`unsupported` summary, zero cycles and exit 3. Run again on a supported host;
this is neither a pass nor a detected leak. Later failures still fail the run.

The exit code is 0 only if the whole time passed, every check ran, none failed and the
cleanup worked. It is 1 after a failure, 2 for wrong arguments and 128 plus the signal
number after a signal. After a failed cycle it starts a new core and goes on; three in
a row end the run. A run under 6 minutes may pass with the clock reminder in
`not_covered`.

**Cleanup:** run as a standalone process. The client adopts orphaned descendants
on Linux and checks its own process tree, not other processes' environments.
It records PID and start time and rechecks ownership before signalling remaining
descendants via pidfd. Forced cleanup of leftover workers fails the run.
`SIGINT`, `SIGTERM` and `SIGHUP` clean up too. After `SIGKILL` the cores end by
themselves as their input closes, but the folder `oms-soak-*` stays in `TMPDIR`; look
that no soak is running before you remove it.

**Not covered:** real providers and logins, Pi and Kiro workers, the Bubblewrap boundary,
systemd timers and scheduled agent work, remote machines, a full disk, and a reboot. The
due time of the immediate reminder is edited, and the reminders are dated a day back so that the daily limit does not end the run, in the store under the core's lock; only
the other one waits for real. Suspending the computer stops the monotonic clock but not
the wall clock: compare `elapsed_s` with `wall_s`.
