#!/usr/bin/env python3
"""Opt-in endurance client for `oms serve`, with fake providers only. See docs/soak.md.

Every process it starts gets a private HOME, private XDG folders and a PATH of
links to a few system tools. Rows on stdout are JSON; none holds a path, a task,
worker text or an environment value.
"""
import argparse
import collections
import contextlib
import ctypes
import fcntl
import hashlib
import json
import os
import pathlib
import queue
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

FAKE = pathlib.Path(__file__).resolve().parent.parent / "tests/fake/provider.sh"
PROTOCOL = 6
PROVIDERS = ("codex", "claude", "agy")
MODEL_CALLS = ("codex exec", "claude -p", "agy --input-format")
# All that OMS and the fake run. No provider, ssh, gh, curl or systemd is among them.
TOOLS = (
    "sh bash git ps date env cat grep head sed awk sleep setsid ls tr cksum cut "
    "dirname mkdir rm mv cp touch"
).split()
CONFIG = """[limits]
max_parallel_workers = 3
max_global_workers = 3
max_provider_workers = 1
max_fallbacks = 0
timeout_secs = 60
keep_runs = 100
"""
SESSION, PEER = "soak", "soak-peer"
CHECK = "test -f a.txt"
REPLY, SETTLE, STOP = 45, 30, 20  # seconds; the end of every wait
RESTART_EVERY, GOAL_EVERY = 50, 10  # cycles
CLOCK_LATE = 180  # a one-minute reminder, the core's 30 s look and a busy host
FAILS_IN_A_ROW, KEPT_FAILURES = 3, 20
# Over the first sample of the same process: a leak, not the noise of a few cycles.
RSS_GROWTH_KIB, FD_GROWTH, THREAD_GROWTH = 256 * 1024, 32, 64
DISK_KIB, SLOT_FILES = 512 * 1024, 64
CHECKS = (
    "initialize goal_active goal_met reminder_ack reminder_redelivered clock_reminder_ack "
    "main_restart parallel duplicate queued_cancel timeout provider_crash isolated_write "
    "core_crash stale_slot stale_request cleanup"
).split()


class SoakError(Exception):
    """A failed check. `facts` are numbers and protocol words, never text."""

    def __init__(self, code, **facts):
        super().__init__(code)
        self.code, self.facts = code, facts


class Stopped(BaseException):
    def __init__(self, number):
        super().__init__(number)
        self.number = number


def need(ok, code, **facts):
    if not ok:
        raise SoakError(code, **{k: word(v) for k, v in facts.items()})


def word(value):
    """A number or a protocol word; anything else is only said to be there."""
    if value is None or isinstance(value, (bool, int, float)):
        return value
    text = str(value)
    return text if re.fullmatch(r"[a-z][a-z_.]{0,40}", text) else "other"


def eventually(code, test, secs=SETTLE):
    end = time.monotonic() + secs
    while not test():
        need(time.monotonic() < end, code)
        time.sleep(0.03)


def emit(**row):
    print(json.dumps(row, separators=(",", ":")), flush=True)


def identity(pid):
    try:
        fields = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        return int(fields[19]), fields[0]
    except (OSError, IndexError, ValueError):
        return None, None


class Rig:
    """The disposable HOME: repository, configuration, tools and fake providers."""

    def __init__(self, binary):
        self.root = pathlib.Path(tempfile.mkdtemp(prefix="oms-soak-")).resolve()
        try:
            self._fill(binary)
        except BaseException:
            shutil.rmtree(self.root, ignore_errors=True)
            raise

    def _fill(self, binary):
        self.home, self.bin = self.root / "home", self.root / "bin"
        self.repo = self.home / "repo"
        for path in (self.bin, self.repo, self.home / "run"):
            path.mkdir(parents=True, mode=0o700)
        # Copies: a rebuild or a removed checkout must not change a day-long run.
        self.oms = self.bin / "oms"
        shutil.copyfile(binary, self.oms)
        fake = self.bin / "provider.sh"
        shutil.copyfile(FAKE, fake)
        self.oms.chmod(0o700)
        fake.chmod(0o700)
        with open(self.oms, "rb") as f:
            self.sha256 = hashlib.file_digest(f, "sha256").hexdigest()
        for name in PROVIDERS:
            (self.bin / name).symlink_to(fake)
        for name in TOOLS:
            real = shutil.which(name, path="/usr/bin:/bin")
            need(real, "tool_missing")
            (self.bin / name).symlink_to(real)
        # Built from nothing: no key, login, agent socket, bus or proxy gets in.
        xdg = {"CONFIG": ".config", "STATE": ".local/state", "DATA": ".local/share", "CACHE": ".cache"}
        self.env = {
            "HOME": str(self.home),
            "PATH": str(self.bin),
            "TMPDIR": str(self.home / "run"),
            "TMUX_TMPDIR": str(self.home / "run"),
            "XDG_RUNTIME_DIR": str(self.home / "run"),
            "LANG": "C.UTF-8",
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_TERMINAL_PROMPT": "0",
            **{f"XDG_{k}_HOME": str(self.home / v) for k, v in xdg.items()},
        }
        self.state = self.home / ".local/state/oms"
        config = self.home / ".config/oms/config.toml"
        config.parent.mkdir(parents=True)
        config.write_text(CONFIG)
        (self.repo / "a.txt").write_text("hello\n")
        self.git("init", "-q")
        self.git("add", ".")
        self.git("commit", "-qm", "i")
        self.head = self.git("rev-parse", "HEAD")

    def git(self, *args):
        who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        out = subprocess.run(
            [self.bin / "git", *who, *args], cwd=self.repo, env=self.env, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=SETTLE, check=False,
        )
        need(out.returncode == 0, "git_failed", exit=out.returncode)
        return out.stdout

    def gate(self, is_open):
        path = self.home / "open"
        path.touch() if is_open else path.unlink(missing_ok=True)

    def calls(self):
        """Model calls of this cycle, without probes."""
        try:
            lines = (self.home / "calls").read_text().splitlines()
        except FileNotFoundError:
            return 0
        return sum(line.startswith(MODEL_CALLS) for line in lines)

    def forget_calls(self):
        with contextlib.suppress(FileNotFoundError):
            os.truncate(self.home / "calls", 0)

    def due(self, schedule):
        """Makes one schedule due now, under the lock the core takes."""
        book = self.state / "schedules/book.json"
        with open(self.state / "schedules/lock", "a") as lock:
            end = time.monotonic() + SETTLE
            while True:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    need(time.monotonic() < end, "schedule_lock_held")
                    time.sleep(0.02)
            data = json.loads(book.read_text())
            # A session sets a few one-time reminders a day only; this one sets one each cycle.
            for row in data["schedules"]:
                row["created_at"] = min(row["created_at"], int(time.time()) - 86401)
            for row in data["schedules"]:
                if row["id"] == schedule:
                    row["next_due"] = int(time.time()) - 5
            new = book.with_name("soak.new")
            new.write_text(json.dumps(data))
            new.replace(book)

    @staticmethod
    def owned():
        """Follow only this standalone client's children, including adopted orphans."""
        root = os.getpid()
        pending, found = [root], {}
        while pending:
            parent = pending.pop()
            for task in pathlib.Path(f"/proc/{parent}/task").glob("*/children"):
                with contextlib.suppress(OSError):
                    for pid in map(int, task.read_text().split()):
                        start, state = identity(pid)
                        if state == "Z" and parent == root:
                            if not any(c.child.pid == pid for c in Core.live):
                                os.waitpid(pid, os.WNOHANG)
                        elif start is not None and pid not in found:
                            need(len(found) < 512, "too_many_descendants")
                            found[pid] = start
                            pending.append(pid)
        return found

    def kill_owned(self):
        """Recheck ancestry and start time after opening the pidfd."""
        killed = 0
        for _ in range(100):
            left = self.owned()
            if not left:
                break
            for pid in left:
                with contextlib.suppress(OSError):
                    fd = os.pidfd_open(pid)
                    try:
                        if self.owned().get(pid) == left[pid]:
                            signal.pidfd_send_signal(fd, signal.SIGKILL)
                            killed += 1
                    finally:
                        os.close(fd)
            time.sleep(0.05)
        return killed

    def disk_kib(self):
        blocks = 0
        for at, _, files in os.walk(self.home):
            for name in files:
                with contextlib.suppress(OSError):
                    blocks += os.lstat(os.path.join(at, name)).st_blocks
        return blocks // 2

    def remove(self):
        for _ in range(5):
            shutil.rmtree(self.root, ignore_errors=True)
            if not self.root.exists():
                return True
            time.sleep(0.1)
        return False


class Core:
    """One `oms serve` and its JSON-RPC stream."""

    live = set()

    def __init__(self, rig):
        self.rig, self.next, self.replies = rig, 1, {}
        self.finished, self.fired = collections.Counter(), []
        self.rows, self.panicked = queue.Queue(maxsize=4096), False
        self.child = subprocess.Popen(
            [rig.oms, "serve"], cwd=rig.repo, env=rig.env,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        self.start_ticks = identity(self.child.pid)[0]
        Core.live.add(self)
        self.errors = threading.Thread(target=self._errors, daemon=True)
        for reader in (self.errors, threading.Thread(target=self._read, daemon=True)):
            reader.start()
        self.hello = self.call("initialize", protocol_version=PROTOCOL, client="soak")
        need(self.hello["protocol_version"] == PROTOCOL, "wrong_protocol")
        need({"agent.run", "goal.update", "schedule.set"} <= set(self.hello["methods"]), "wrong_methods")
        need(set(PROVIDERS) <= set(self.hello["providers"]), "wrong_providers")
        need(self.hello["limits"]["max_provider_workers"] == 1, "config_not_read")

    def _read(self):
        with self.child.stdout as out, contextlib.suppress(queue.Full):
            while line := out.readline(1 << 20):
                try:
                    row = json.loads(line) if line.endswith(b"\n") else None
                except ValueError:
                    row = None
                self.rows.put(row if isinstance(row, dict) else "bad", timeout=REPLY)
            self.rows.put(None, timeout=REPLY)

    def _errors(self):
        # Read so that the pipe never fills; only whether it panicked is kept.
        with self.child.stderr as err:
            while line := err.readline(65536):
                self.panicked |= b"panicked at" in line

    def pump(self, end):
        """Takes one row; False once `end` has come."""
        try:
            row = self.rows.get(timeout=max(0, end - time.monotonic()))
        except queue.Empty:
            return False
        need(row is not None, "core_ended", exit=self.child.poll())
        need(row != "bad", "stdout_not_protocol")
        need(len(self.finished) + len(self.fired) < 1024, "notification_overflow")
        if "method" not in row:
            need(row["id"] == self.next - 1 and not self.replies, "unexpected_reply")
            self.replies[row["id"]] = row
        elif row["method"] == "agent.finished":
            self.finished[row["params"]["run"]["id"]] += 1
        elif row["method"] == "schedule.fired":
            self.fired.append(row["params"])
        return True

    def ask(self, method, **params):
        """The reply as it is, an error too."""
        at, self.next = self.next, self.next + 1
        row = {"jsonrpc": "2.0", "id": at, "method": method, "params": params}
        try:
            self.child.stdin.write(json.dumps(row).encode() + b"\n")
            self.child.stdin.flush()
        except OSError:
            raise SoakError("core_ended", exit=self.child.poll()) from None
        end = time.monotonic() + REPLY
        while at not in self.replies:
            need(self.pump(end), "no_reply", method=method)
        return self.replies.pop(at)

    def call(self, method, **params):
        row = self.ask(method, **params)
        if "error" in row:
            kind = (row["error"].get("data") or {}).get("kind")
            need(False, "rpc_error", method=method, kind=kind)
        return row["result"]

    def start(self, task, provider, session=SESSION, **more):
        given = {"action": "ask", "session": session, "cwd": str(self.rig.repo), **more}
        return self.call("agent.run", task=task, provider=provider, **given)

    def run(self, task, provider, **more):
        started = self.start(task, provider, **more)
        need(not started["duplicate"], "unexpected_duplicate")
        return started["run"]["id"]

    def get(self, run):
        return self.call("agent.get", id=run)["run"]

    def wait(self, run, status, kind=None):
        """Waits for the end of a run, which must be this one."""
        got = self.call("agent.wait", id=run)["run"]
        why = (got["error"] or {}).get("kind")
        need(got["status"] == status and why == kind, "wrong_end", status=got["status"], kind=why, wanted=status)
        return got

    def serve_session(self):
        self.call("schedule.list", session=SESSION, cwd=str(self.rig.repo))

    def take_fire(self, schedule):
        """The notice of one schedule; others stay for whoever waits for them."""
        end = time.monotonic() + SETTLE
        while True:
            for fire in self.fired:
                if fire["schedule"]["id"] == schedule:
                    self.fired.remove(fire)
                    return fire["fire"]
            need(self.pump(end), "reminder_not_fired")

    def ack(self, schedule, fire):
        need(fire["outcome"] == "reminded", "wrong_outcome", outcome=fire["outcome"])
        self.call("schedule.set", id=schedule, op="delivered", due=fire["due"])
        [kept] = self.call("schedule.list", id=schedule)["schedules"]
        done = (kept["state"], kept["fires"], kept["pending"]) == ("done", 1, [])
        need(done, "reminder_not_settled", state=kept["state"], fires=kept["fires"])

    def kill(self):
        Core.live.discard(self)
        if self.start_ticks is not None and identity(self.child.pid)[0] == self.start_ticks:
            with contextlib.suppress(OSError):
                self.child.kill()
        self.child.wait(STOP)
        self.errors.join(STOP)  # Its last words may be a panic, still in the pipe.
        with contextlib.suppress(OSError):
            self.child.stdin.close()

    def close(self):
        """A stop as Pi asks for one: it must end by itself, with exit code 0."""
        try:
            self.call("shutdown")
            code = self.child.wait(STOP)
        except subprocess.TimeoutExpired:
            raise SoakError("core_did_not_stop") from None
        finally:
            self.kill()
        need(code == 0 and not self.panicked, "core_stopped_badly", exit=code)

    def usage(self):
        proc = pathlib.Path("/proc", str(self.child.pid))
        try:
            status = dict(line.split(":", 1) for line in (proc / "status").read_text().splitlines())
            fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
            fds = len(os.listdir(proc / "fd"))
        except (OSError, IndexError):
            raise SoakError("core_ended", exit=self.child.poll()) from None
        tick = os.sysconf("SC_CLK_TCK")
        return {
            "rss_kib": int(status["VmRSS"].split()[0]),
            "cpu_s": round((int(fields[11]) + int(fields[12])) / tick, 2),
            "children_cpu_s": round((int(fields[13]) + int(fields[14])) / tick, 2),
            "fds": fds,
            "threads": int(status["Threads"]),
        }


class Soak:
    def __init__(self, rig, seconds, interval):
        self.rig, self.seconds, self.interval = rig, seconds, interval
        self.begun, self.wall = time.monotonic(), time.time()
        self.checks = collections.Counter(dict.fromkeys(CHECKS, 0))
        self.failures, self.failed, self.in_a_row = [], 0, 0
        self.cycle = self.overruns = self.restarts = 0
        self.peak, self.main, self.goal = {}, None, None
        self.clock = None  # the reminder left to the real clock: its id and when it was set

    def elapsed(self):
        return time.monotonic() - self.begun

    def ok(self, name):
        self.checks[name] += 1

    # The long-lived core and what it keeps.

    def open_main(self):
        self.main = Core(self.rig)
        self.baseline, self.old_cpu = None, 0
        self.ok("initialize")
        self.main.serve_session()

    def start_goal(self):
        item = {"text": "the file is there", "command": CHECK}
        goal = self.main.call(
            "goal.update", session=SESSION, op="start", cwd=str(self.rig.repo), objective="soak",
            criteria=[item], turns=GOAL_EVERY * 2, workers=4, approved=True,
        )["goal"]
        self.goal = {"id": goal["id"], "turns": 0}
        self.see_goal(self.main)

    def see_goal(self, core):
        goal = core.call("goal.get", session=SESSION)["goal"]
        need(goal is not None, "goal_lost")
        same = goal["id"] == self.goal["id"] and goal["turns"] == self.goal["turns"]
        need(goal["state"] == "active" and same, "goal_changed", state=goal["state"], turns=goal["turns"])

    def settle(self, wanted):
        said = self.main.call(
            "goal.update", session=SESSION, op="settle", goal_id=self.goal["id"],
            turn=self.goal["turns"], tools=1, tokens=10,
        )
        need(said["next"] == wanted, "goal_wrong_next", next=said["next"], wanted=wanted)
        self.goal["turns"] += 1

    def goal_turn(self, meet):
        self.see_goal(self.main)
        self.settle("continue")
        self.see_goal(self.main)
        self.ok("goal_active")
        if not meet:
            return
        # A tick counts only with a run of the criterion's own command.
        env = {"PATH": str(self.rig.bin)}
        job = self.main.call("job.start", command=CHECK, cwd=str(self.rig.repo), session=SESSION, env=env)
        run = self.main.wait(job["run"]["id"], "succeeded")["id"]
        self.main.call(
            "goal.update", session=SESSION, op="update", goal_id=self.goal["id"], item=1, evidence="ran", run=run
        )
        self.settle("met")
        self.ok("goal_met")
        self.start_goal()

    def remind(self):
        text = f"soak reminder {self.cycle}"
        said = self.main.call(
            "schedule.set", session=SESSION, cwd=str(self.rig.repo), in_minutes=1, remind=text
        )
        need(said["needs_approval"] is False, "reminder_needs_approval")
        return said["schedule"]["id"]

    def reminder(self):
        """One made due at once; its notice may have to outlive the core that sent it."""
        said = self.remind()
        self.rig.due(said)
        self.main.serve_session()
        return said, self.main.take_fire(said)

    def clock_reminder(self):
        """Settles the one the real clock fires, whenever its notice comes."""
        if self.clock is None:
            self.clock = (self.remind(), time.monotonic())
        name, since = self.clock
        for fire in [f for f in self.main.fired if f["schedule"]["id"] == name]:
            self.main.fired.remove(fire)
            need(time.monotonic() - since > 55, "clock_reminder_early")
            self.main.ack(name, fire["fire"])
            self.ok("clock_reminder_ack")
            self.clock = None
            return
        need(time.monotonic() - since < CLOCK_LATE, "clock_reminder_late")

    def restart(self, crash):
        """Replaces the main core while a goal is active and a notice unacknowledged."""
        name, fire = self.reminder()
        done = self.main.run(f"FAKE=ok before restart {self.cycle}", "agy")
        self.main.wait(done, "succeeded")
        self.main.kill() if crash else self.main.close()
        need(not self.main.panicked, "core_panicked")
        self.restarts += 1
        self.open_main()
        again = self.main.take_fire(name)
        need(again["due"] == fire["due"], "reminder_other_fire")
        self.main.ack(name, again)
        self.ok("reminder_redelivered")
        self.see_goal(self.main)
        need(self.main.get(done)["status"] == "succeeded", "run_lost")
        self.ok("main_restart")

    # Workers.

    def parallel(self):
        n, main = self.cycle, self.main
        self.rig.gate(False)
        tasks = [(f"FAKE=gate part {n} {p}", p) for p in PROVIDERS]
        runs = [main.run(*task) for task in tasks]
        need(len(set(runs)) == len(runs), "run_id_reused")
        eventually("workers_not_parallel", lambda: all(main.get(r)["status"] == "running" for r in runs))
        twin = main.start(*tasks[0])
        need(twin["duplicate"] is True and twin["run"]["id"] == runs[0], "duplicate_started")
        extra = main.run(f"FAKE=ok queued {n}", "codex")
        status = main.get(extra)["status"]
        need(status == "queued", "not_queued", status=status)
        main.call("agent.cancel", id=extra)
        main.wait(extra, "cancelled", "cancelled")
        need(self.rig.calls() == 3, "wrong_model_calls", calls=self.rig.calls(), wanted=3)
        self.ok("queued_cancel")
        self.rig.gate(True)
        for run in runs:
            main.wait(run, "succeeded")
        self.ok("parallel")
        self.ok("duplicate")
        return [*runs, extra]

    def failures_told_apart(self):
        n, main = self.cycle, self.main
        hung = main.run(f"FAKE=hang {n}", PROVIDERS[n % 3], timeout_secs=1)
        main.wait(hung, "timed_out", "timeout")
        eventually("timeout_left_processes", lambda: set(self.rig.owned()) == {main.child.pid})
        self.ok("timeout")
        crashed = main.run(f"FAKE=crash {n}", PROVIDERS[(n + 1) % 3])
        main.wait(crashed, "failed", "provider_crashed")
        self.ok("provider_crash")
        return [hung, crashed]

    def isolated_write(self):
        rig, main = self.rig, self.main
        who = PROVIDERS[self.cycle % 3]
        run = main.run(f"FAKE=edit {self.cycle}", who, action="delegate", mode="write")
        got = main.wait(run, "succeeded")
        need(got["changed_files"] == ["M\ta.txt", f"A\tmade-by-{who}"], "wrong_changed_files")
        patch = pathlib.Path(got["patch"] or "/")
        need(patch.is_file() and rig.state in patch.parents, "patch_missing")
        rig.git("apply", "--check", str(patch))
        self.untouched()
        self.ok("isolated_write")
        return [run]

    def untouched(self):
        rig = self.rig
        clean = not rig.git("status", "--porcelain") and rig.git("rev-parse", "HEAD") == rig.head
        need(clean and (rig.repo / "a.txt").read_text() == "hello\n", "repository_changed")
        need(len(rig.git("worktree", "list", "--porcelain").split("\n\n")) == 2, "worktree_left")
        need(not any((rig.state / "worktrees").iterdir()), "worktree_left")

    def core_crash(self):
        """A second core dies with a worker; its place and its request must come free."""
        rig, main, task = self.rig, self.main, f"FAKE=gate peer {self.cycle}"
        rig.gate(False)
        peer = Core(rig)
        lost = peer.run(task, "codex", session=PEER)
        eventually("peer_not_running", lambda: peer.get(lost)["status"] == "running")
        waits = main.run(f"FAKE=ok after peer {self.cycle}", "codex")
        eventually("place_not_shared", lambda: main.get(waits)["status"] == "waiting")
        peer.kill()
        need(not peer.panicked, "core_panicked")
        main.wait(waits, "succeeded")
        self.ok("stale_slot")
        heir = Core(rig)
        need(heir.hello["recovered"] == 1, "wrong_recovered", recovered=heir.hello["recovered"])
        eventually("crash_not_settled", lambda: heir.get(lost)["status"] == "interrupted")
        eventually("orphan_left", lambda: set(rig.owned()) == {main.child.pid, heir.child.pid})
        self.ok("core_crash")
        self.see_goal(heir)
        rig.gate(True)
        again = heir.run(task, "codex", session=PEER)
        heir.wait(again, "succeeded")
        need(again != lost, "run_id_reused")
        self.ok("stale_request")
        heir.close()
        return [waits]

    # One cycle.

    def run_cycle(self):
        n = self.cycle
        self.rig.forget_calls()
        self.goal_turn(n % GOAL_EVERY == 1)
        said, fire = self.reminder()
        self.main.ack(said, fire)
        self.ok("reminder_ack")
        self.clock_reminder()
        runs = self.parallel() + self.failures_told_apart() + self.isolated_write() + self.core_crash()
        # The parallel 3, timeout, crash, write, and 3 around the crashed core: the
        # duplicate and the cancelled one reached no provider.
        need(self.rig.calls() == 9, "wrong_model_calls", calls=self.rig.calls(), wanted=9)
        end = time.monotonic() + SETTLE
        while any(not self.main.finished[r] for r in runs):
            need(self.main.pump(end), "no_finished_notice")
        need(all(self.main.finished[r] == 1 for r in runs), "finished_twice")
        self.main.finished.clear()
        if n % RESTART_EVERY == 1:
            self.restart(crash=n // RESTART_EVERY % 2 == 1)
        eventually("process_left", lambda: set(self.rig.owned()) == {self.main.child.pid})
        self.untouched()
        need(not self.main.panicked, "core_panicked")
        self.ok("cleanup")

    def recount(self):
        """The next cycle clears both counts. Since `run_cycle` checked them, an idle or
        restarted core must have called no model and ended no run."""
        calls, wanted = self.rig.calls(), 9 + (self.cycle % RESTART_EVERY == 1)  # A restart runs one.
        need(calls == wanted, "wrong_model_calls", calls=calls, wanted=wanted)
        need(not self.main.finished, "finished_twice")

    def sample(self, took):
        use = self.main.usage()
        spent, self.old_cpu = use["cpu_s"] - self.old_cpu, use["cpu_s"]
        slots = len(os.listdir(self.rig.state / "slots"))
        use |= {
            "disk_kib": self.rig.disk_kib(),
            "runs": len(os.listdir(self.rig.state / "runs")),
            "slot_files": slots,
        }
        emit(
            type="sample", cycle=self.cycle, t=round(self.elapsed(), 1), took_s=round(took, 1),
            core=self.restarts, cycle_cpu_s=round(spent, 2), **use,
        )
        for key, value in use.items():
            self.peak[key] = max(value, self.peak.get(key, 0))
        if self.baseline is None:
            self.baseline = use
        for key, most in (("rss_kib", RSS_GROWTH_KIB), ("fds", FD_GROWTH), ("threads", THREAD_GROWTH)):
            grown = use[key] - self.baseline[key]
            need(grown <= most, f"{key}_growth", grown=grown, limit=most)
        need(use["disk_kib"] <= DISK_KIB, "disk_growth", kib=use["disk_kib"])
        need(slots <= SLOT_FILES, "slot_files_growth", files=slots)

    def note(self, error):
        if isinstance(error, SoakError):
            row = {"code": error.code, **error.facts}
        else:
            # Its message may quote data; the type and the line are enough to find it.
            at = error.__traceback__
            while at.tb_next:
                at = at.tb_next
            row = {"code": "client_error", "error": type(error).__name__, "line": at.tb_lineno}
        row = {"cycle": self.cycle, "t": round(self.elapsed(), 1), **row}
        emit(type="failure", **row)
        self.failed += 1
        self.in_a_row += 1
        if len(self.failures) < KEPT_FAILURES:
            self.failures.append(row)

    def reset(self):
        """After a failure: nothing of the old cycle may fail the next one."""
        for core in list(Core.live):
            core.kill()
        self.rig.kill_owned()
        self.rig.gate(False)
        self.open_main()
        self.main.call("goal.update", session=SESSION, op="clear")
        self.clock = None
        self.start_goal()

    def idle(self, until):
        """Waits for the next cycle and still takes what the core says."""
        while time.monotonic() < until:
            if not self.main.pump(until):
                return
            if self.clock and self.main.fired:
                self.clock_reminder()

    def loop(self):
        end = self.begun + self.seconds
        self.open_main()
        self.start_goal()
        # Slow startup must not turn a short run into a check of startup alone.
        while self.cycle == 0 or (time.monotonic() < end and self.in_a_row < FAILS_IN_A_ROW):
            self.cycle += 1
            start = time.monotonic()
            try:
                self.run_cycle()
                took = time.monotonic() - start
                self.sample(took)
                self.overruns += took > self.interval
                self.idle(min(end, start + self.interval))
                self.recount()
                self.in_a_row = 0
            except Exception as error:
                self.note(error)
                self.reset()
                if self.in_a_row < FAILS_IN_A_ROW:
                    self.idle(min(end, start + self.interval))
        if self.in_a_row < FAILS_IN_A_ROW:
            self.main.close()

    def missing(self):
        """Checks that never ran, and whether that fails the run: one of a few minutes
        may end before the clock fires."""
        missing = [c for c in CHECKS if not self.checks[c]]
        excused = ["clock_reminder_ack"] if self.seconds < 2 * CLOCK_LATE else []
        return missing, any(c not in excused for c in missing)


def arguments():
    parser = argparse.ArgumentParser(description="Endurance run of `oms serve` with fake providers.")
    parser.add_argument("--binary", required=True, type=pathlib.Path, metavar="PATH", help="the oms to test")
    parser.add_argument("--seconds", type=int, default=86400, metavar="N", help="monotonic time (default: %(default)s)")
    parser.add_argument("--interval", type=int, default=60, metavar="N", help="from cycle to cycle (default: %(default)s)")
    args = parser.parse_args()
    if args.seconds < 1 or args.interval < 1:
        parser.error("--seconds and --interval must be at least 1")
    if sys.platform != "linux" or sys.version_info < (3, 11):
        parser.error("needs Linux and Python 3.11")
    if not (args.binary.is_file() and os.access(args.binary, os.X_OK)):
        parser.error("--binary is not an executable file")
    return args


def unsupported():
    """Prove we can observe and address an owned child before testing leaks."""
    check = "subreaper"
    try:
        if ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
            return check
        check = "proc_namespace"
        if os.readlink("/proc/self") != str(os.getpid()):
            return check
        check = "child_visibility"
        with subprocess.Popen([sys.executable, "-IS", "-c", "import sys; sys.stdin.buffer.read(1)"],
                              stdin=subprocess.PIPE) as child:
            try:
                start, state = identity(child.pid)
                if start is None or state == "Z" or Rig.owned().get(child.pid) != start:
                    return check
                check = "pidfd"
                fd = os.pidfd_open(child.pid)
                try:
                    signal.pidfd_send_signal(fd, 0)
                finally:
                    os.close(fd)
            finally:
                child.stdin.close()
                child.wait(timeout=5)
    except (AttributeError, OSError):
        return check
    return None


def main():
    args = arguments()
    reason = unsupported()
    if reason:
        emit(type="summary", status="unsupported", code=reason, cycles=0)
        return 3

    def stop(number, _):
        # Once: a second signal must not cut the cleanup short.
        for each in signals:
            signal.signal(each, signal.SIG_IGN)
        raise Stopped(number)

    signals = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
    for each in signals:
        signal.signal(each, stop)
    rig = soak = None
    stopped, killed, removed = 0, 0, True
    try:
        rig = Rig(args.binary)
        soak = Soak(rig, args.seconds, args.interval)
        emit(type="start", binary_sha256=rig.sha256, seconds=args.seconds, interval=args.interval, protocol=PROTOCOL)
        soak.loop()
    except Stopped as error:
        stopped = error.number
    except BrokenPipeError:
        # Nobody reads the rows any more.
        os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
        stopped = signal.SIGPIPE
    except Exception as error:
        if soak is None:
            code = error.code if isinstance(error, SoakError) else type(error).__name__
            emit(type="failure", cycle=0, code="setup", error=code)
        else:
            soak.note(error)
    finally:
        for each in signals:
            signal.signal(each, signal.SIG_IGN)
        elapsed = soak.elapsed() if soak else 0
        if rig:
            for core in list(Core.live):
                with contextlib.suppress(Exception):
                    core.kill()
            killed = rig.kill_owned()
            removed = not rig.owned() and rig.remove()
    if soak is None:
        return 128 + stopped if stopped else 1
    missing, lacking = soak.missing()
    whole = elapsed >= args.seconds
    passed = whole and removed and not (stopped or soak.failed or lacking or killed)
    emit(
        type="summary",
        status="interrupted" if stopped else "passed" if passed else "failed",
        elapsed_s=round(elapsed, 1),
        wall_s=round(time.time() - soak.wall, 1),
        required_s=args.seconds,
        time_reached=whole,
        cycles=soak.cycle,
        overruns=soak.overruns,
        main_restarts=soak.restarts,
        checks=dict(soak.checks),
        not_covered=missing,
        failed=soak.failed,
        failures=soak.failures,
        peak=soak.peak,
        cleanup={"killed": killed, "removed": removed},
    )
    return 128 + stopped if stopped else int(not passed)


if __name__ == "__main__":
    sys.exit(main())
