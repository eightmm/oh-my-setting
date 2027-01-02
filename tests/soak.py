#!/usr/bin/env python3
"""What `scripts/soak.py` must not report as passed: one cycle with a stand-in core."""
import argparse, contextlib, importlib.util, io, json, signal, sys, tempfile, time, unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("soak", Path(__file__).resolve().parents[1] / "scripts/soak.py")
soak = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(soak)

# Every request gets all of this and its run; the client takes what it needs.
REPLY = {
    "protocol_version": soak.PROTOCOL, "providers": soak.PROVIDERS, "recovered": 1,
    "methods": ["agent.run", "goal.update", "schedule.set"], "limits": {"max_provider_workers": 1},
    "goal": {"id": "g", "turns": 0, "state": "active"}, "duplicate": False,
    "needs_approval": False, "schedule": {"id": "s"},
    "schedules": [{"state": "done", "fires": 1, "pending": []}],
}
CORE = """#!%s -I
import json, os, pathlib, sys
fault, reply = %r, %r
home, me = pathlib.Path(os.environ["HOME"]), f"{os.getpid()} "
state = home / ".local/state/oms"
for name in ("schedules", "slots", "runs", "worktrees"):
    (state / name).mkdir(parents=True, exist_ok=True)
(state / "schedules/book.json").write_text('{"schedules": []}')

def say(**row):
    print(json.dumps(row), flush=True)

def call_model():
    with open(home / "calls", "a") as calls:
        calls.write("codex exec\\n")

for line in sys.stdin:
    row = json.loads(line)
    method, params = row["method"], row["params"]
    run = {"id": params.get("id") or me + params.get("task", ""), "error": None}
    if method == "agent.wait" or "before restart" in run["id"]:
        run["status"] = "succeeded"
    elif "after peer" in run["id"]:
        run["status"] = "waiting"
    else:
        run["status"] = "running" if run["id"].startswith(me) else "interrupted"
    if method == "agent.run":
        call_model()
    # The last request of the cycle: from here on nobody asks for a worker.
    if method == "agent.get" and "before restart" in run["id"]:
        if fault == "calls a model unasked":
            call_model()
        if fault == "ends a run again":
            say(method="agent.finished", params={"run": run})
    if (fault == "peer panics, is killed" and method == "agent.run" and row["id"] == 2
            or fault == "main panics, is killed" and method == "agent.run" and "before restart" in run["id"]
            or fault == "panics as it stops" and method == "shutdown"):
        print("thread 'x' panicked at src/x.rs:1:1:", file=sys.stderr, flush=True)
    say(id=row["id"], result={**reply, "run": run})
    if method == "agent.run":
        say(method="agent.finished", params={"run": run})
    if method == "schedule.list" and "session" in params:
        say(method="schedule.fired", params={"schedule": {"id": "s"}, "fire": {"outcome": "reminded", "due": 1}})
    if method == "shutdown":
        break
"""
FAULTS = {
    "calls a model unasked": "wrong_model_calls",
    "ends a run again": "finished_twice",
    "peer panics, is killed": "core_panicked",
    "main panics, is killed": "core_panicked",
    "panics as it stops": "core_stopped_badly",
}
# The steps a stand-in has no workers for: six runs make up for their model calls.
STEPS = {
    "goal_turn": lambda self, meet: None,
    "clock_reminder": lambda self: None,
    "parallel": lambda self: [self.main.run(f"part {n}", "codex") for n in range(6)],
    "failures_told_apart": lambda self: [],
    "isolated_write": lambda self: [],
    "missing": lambda self: ([], False),
}
restart, read_errors = soak.Soak.restart, soak.Core._errors


def read_late(core):
    time.sleep(0.3)  # A busy host: the core is gone before its stderr is read.
    read_errors(core)


@unittest.skipUnless(sys.platform == "linux" and sys.version_info >= (3, 11), "the soak needs Linux and Python 3.11")
class PreflightTest(unittest.TestCase):
    def test_unobservable_is_neither_a_leak_nor_a_pass(self):
        # A synthetic child and fd: never probe or signal a real process here.
        with (mock.patch.object(soak.ctypes, "CDLL") as libc,
              mock.patch.object(soak.os, "readlink") as link,
              mock.patch.object(soak.subprocess, "Popen") as child,
              mock.patch.object(soak, "identity", return_value=(42, "S")),
              mock.patch.object(soak.Rig, "owned") as owned,
              mock.patch.object(soak.os, "pidfd_open", return_value=456, create=True) as pidfd,
              mock.patch.object(signal, "pidfd_send_signal", side_effect=PermissionError, create=True) as send,
              mock.patch.object(soak.os, "close") as close,
              mock.patch.object(soak, "arguments"), mock.patch.object(soak.Rig, "__init__") as setup):
            child.return_value.__enter__.return_value.pid = 123
            for name in ("subreaper", "proc_namespace", "child_visibility", "pidfd"):
                libc.return_value.prctl.return_value = int(name == "subreaper")
                link.return_value = "other" if name == "proc_namespace" else str(soak.os.getpid())
                owned.return_value = {123: 42} if name == "pidfd" else {}
                with self.subTest(name), contextlib.redirect_stdout(io.StringIO()) as rows:
                    self.assertEqual(soak.main(), 3)
                    setup.assert_not_called()
                    self.assertEqual(json.loads(rows.getvalue()), dict(type="summary", status="unsupported", code=name, cycles=0))
            pidfd.assert_called_once_with(123)
            send.assert_called_once_with(456, 0)
            close.assert_called_once_with(456)


@unittest.skipUnless(sys.platform == "linux" and sys.version_info >= (3, 11), "the soak needs Linux and Python 3.11")
class VerdictTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if reason := soak.unsupported():
            raise unittest.SkipTest(f"soak process ownership unsupported: {reason}")

    def verdict(self, fault):
        for each in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            self.addCleanup(signal.signal, each, signal.getsignal(each))
        kill = fault == "main panics, is killed"
        steps = {**STEPS, "restart": lambda self, crash: restart(self, kill)}
        errors = read_late if fault == "panics as it stops" else read_errors
        with tempfile.TemporaryDirectory() as at, contextlib.redirect_stdout(io.StringIO()) as rows:
            # An already elapsed deadline forces exactly one cycle, even on slow hosts.
            args = argparse.Namespace(binary=Path(at, "oms"), seconds=0, interval=1)
            args.binary.write_text(CORE % (sys.executable, fault, REPLY))
            with mock.patch.object(soak, "arguments", lambda: args), mock.patch.multiple(soak.Soak, **steps):
                with mock.patch.object(soak.Core, "_errors", errors):
                    code = soak.main()
        summary = json.loads(rows.getvalue().splitlines()[-1])
        self.assertEqual(summary["cycles"], 1, fault)
        return code, summary["status"], {row["code"] for row in summary["failures"]}

    def test_a_core_without_fault_passes(self):
        self.assertEqual(self.verdict("none"), (0, "passed", set()))

    def test_evidence_that_comes_late_or_from_a_killed_core_fails_the_run(self):
        for fault, code in FAULTS.items():
            with self.subTest(fault):
                self.assertEqual(self.verdict(fault), (1, "failed", {code}))


if __name__ == "__main__":
    unittest.main()
