#!/usr/bin/env python3
"""Opt-in Linux benchmark of trusted local OMS builds using fake provider CLIs.

Run: python3 scripts/route-bench.py --baseline /path/to/oms --candidate /path/to/oms
Use --repeats 1 for a smoke run. Each JSONL row is one timed operation (or
worker batch). RSS and FD peaks are sampled for the OMS process only, including
idle samples before/after RPC calls; short-lived peaks may be missed. Cold means
new processes, with no attempt to flush OS caches. Worker time includes the
fake provider's one-second delay. Synthetic ledgers bypass normal rotation.
Use --ledger many-kinds for 1 ask : 4 reviews, or mixed for one each of
ask, review, admission, remote and collection per five rows. Reordered has
those same rows with request_root before the tag on request-only rows.
Judged has two patches per five rows: one applied, rejected and undone,
one not judged. The rejection must survive undo; the application must not.
With --ledger-only, each size gets a new server. After provider discovery,
measure the first, repeated, scoped, detailed, paired and summary requests.
Linux rchar counts all reads including pipes; read_bytes is storage I/O.
Cold CPU is the waited process tree. Live RPC CPU covers the server's threads
only. Its resolution is cpu_tick_ms: zero means no observed tick, not no work.
"""

import argparse
import contextlib
import json
import os
from pathlib import Path
import resource
import selectors
import subprocess
import sys
import tempfile
import time

TIMEOUT = 40
MAX_OUTPUT = 8 * 1024 * 1024
FAKE = Path(__file__).resolve().parents[1] / "tests/fake/provider.sh"
PROVIDERS = ("codex", "claude", "agy", "kiro-cli", "pi")
# Only Git and ordinary utilities required by the fixture/core. No ambient PATH,
# real provider, scheduler, network client, systemd, or machine discovery tools.
UTILITIES = ("git", "sh", "bash", "env", "cat", "grep", "head", "sed", "sleep",
             "true", "false", "mkdir", "dirname", "chmod", "ls", "tr", "cut",
             "cksum", "awk", "cp", "rm", "mv")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def encode(value):
    return (json.dumps(value, separators=(",", ":")) + "\n").encode()


def fixture(home):
    home.mkdir(mode=0o700)
    bin_dir = home / "bin"
    bin_dir.mkdir()
    for tool in UTILITIES:
        path = Path("/usr/bin") / tool
        if not path.is_file():
            path = Path("/bin") / tool
        require(path.is_file(), f"missing fixture utility: {tool}")
        (bin_dir / tool).symlink_to(path)
    for provider in PROVIDERS:
        (bin_dir / provider).symlink_to(FAKE)
    env = {"HOME": str(home), "PATH": str(bin_dir), "LANG": "C",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null",
           "GIT_TERMINAL_PROMPT": "0", "TMUX_TMPDIR": str(home)}
    for key, dirname in (("XDG_CONFIG_HOME", ".config"),
                         ("XDG_STATE_HOME", ".local/state"),
                         ("XDG_DATA_HOME", ".local/share"),
                         ("XDG_CACHE_HOME", ".cache"),
                         ("XDG_RUNTIME_DIR", "runtime"), ("TMPDIR", "tmp")):
        path = home / dirname
        path.mkdir(parents=True, mode=0o700)
        env[key] = str(path)
    repo = home / "repo"
    repo.mkdir()
    (repo / "a.txt").write_text("hello\n")
    for args in (["init", "-q"], ["add", "a.txt"], ["commit", "-qm", "fixture"]):
        subprocess.run([str(bin_dir / "git"), "-c", "user.name=bench", "-c",
                        "user.email=bench@example.invalid", *args], cwd=repo,
                       env=env, check=True, timeout=TIMEOUT, stdout=subprocess.DEVNULL)
    config = home / ".config/oms/config.toml"
    config.parent.mkdir()
    config.write_text("[limits]\nmax_parallel_workers = 4\nmax_global_workers = 4\n"
                      "max_provider_workers = 4\nmax_fallbacks = 0\ntimeout_secs = 20\n")
    extension = home / ".local/share/oms/pi/src/worker.ts"
    extension.parent.mkdir(parents=True)
    extension.touch()
    return repo, env


class Process:
    def __init__(self, binary, args, repo, env):
        self.cold = None if args == ["serve"] else resource.getrusage(resource.RUSAGE_CHILDREN)
        self.started = time.monotonic()
        self.child = subprocess.Popen([str(binary), *args], cwd=repo, env=env,
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                      stderr=subprocess.PIPE, bufsize=0)
        self.proc = Path("/proc") / str(self.child.pid)
        self.identity, _ = self.stat()
        self.selector = selectors.DefaultSelector()
        for stream in (self.child.stdout, self.child.stderr):
            os.set_blocking(stream.fileno(), False)
            self.selector.register(stream, selectors.EVENT_READ)
        os.set_blocking(self.child.stdin.fileno(), False)
        self.pending = bytearray()
        self.next_id = 0
        self.reset(self.started)

    def stat(self):
        try:
            fields = (self.proc / "stat").read_text().rsplit(")", 1)[1].split()
            return fields[19], (int(fields[11]), int(fields[12]))
        except (OSError, IndexError, ValueError):
            return None, None

    def ticks(self):
        identity, ticks = self.stat()
        return ticks if identity == self.identity else None

    def reset(self, start=None):
        self.before = self.ticks() if start is None else None
        self.started = time.monotonic() if start is None else start
        self.deadline = self.started + TIMEOUT
        self.input_bytes = self.output_bytes = self.stderr_bytes = 0
        self.stderr_tail = b""
        self.rss = self.fds = None
        self.sample()

    def sample(self):
        try:
            for line in (self.proc / "status").read_text().splitlines():
                if line.startswith("VmRSS:"):
                    self.rss = max(self.rss or 0, int(line.split()[1]) * 1024)
            self.fds = max(self.fds or 0, len(list((self.proc / "fd").iterdir())))
        except OSError:
            pass

    def pump(self):
        remaining = self.deadline - time.monotonic()
        require(remaining > 0, f"operation timed out; stderr={self.stderr_tail!r}")
        self.sample()
        for key, _ in self.selector.select(min(remaining, 0.01)):
            data = os.read(key.fd, 65536)
            if not data:
                self.selector.unregister(key.fileobj)
            elif key.fileobj is self.child.stdout:
                self.output_bytes += len(data)
                self.pending.extend(data)
            else:
                self.stderr_bytes += len(data)
                self.stderr_tail = (self.stderr_tail + data)[-2048:]
        require(self.output_bytes + self.stderr_bytes <= MAX_OUTPUT,
                "operation exceeded output budget")

    def send(self, method, params):
        self.next_id += 1
        data = encode(dict(jsonrpc="2.0", id=self.next_id, method=method, params=params))
        require(len(data) <= 4096, "request exceeds pipe write budget")
        require(os.write(self.child.stdin.fileno(), data) == len(data), "short RPC write")
        self.input_bytes += len(data)
        return self.next_id

    def receive(self, ids):
        replies = {}
        while len(replies) < len(ids):
            if b"\n" not in self.pending:
                require(self.child.stdout in [k.fileobj for k in self.selector.get_map().values()],
                        f"RPC stdout closed; stderr={self.stderr_tail!r}")
                self.pump()
                continue
            line, _, rest = self.pending.partition(b"\n")
            self.pending = rest
            row = json.loads(line)
            require(row.get("jsonrpc") == "2.0", "invalid RPC envelope")
            if "id" not in row and "method" in row:
                continue  # worker lifecycle notification
            ident = row.get("id")
            require(ident in ids and ident not in replies, f"unexpected RPC id {ident}")
            require("error" not in row and "result" in row,
                    f"RPC failed: {str(row)[:2048]}")
            replies[ident] = row["result"]
        return [replies[ident] for ident in ids]

    def call(self, method, params):
        return self.receive([self.send(method, params)])[0]

    def finish(self):
        self.child.stdin.close()
        while self.selector.get_map():
            self.pump()
        require(self.child.wait(timeout=max(0.01, self.deadline - time.monotonic())) == 0,
                f"OMS exited unsuccessfully; stderr={self.stderr_tail!r}")
        return bytes(self.pending)

    def metrics(self):
        self.sample()
        elapsed = time.monotonic() - self.started
        user = system = tick = None
        if self.child.returncode is not None and self.cold is not None:
            after = resource.getrusage(resource.RUSAGE_CHILDREN)
            user = round(1000 * (after.ru_utime - self.cold.ru_utime), 3)
            system = round(1000 * (after.ru_stime - self.cold.ru_stime), 3)
        elif self.before and (now := self.ticks()):
            tick = 1000 / os.sysconf('SC_CLK_TCK')
            user = (now[0] - self.before[0]) * tick
            system = (now[1] - self.before[1]) * tick
        return dict(elapsed_ms=round(elapsed * 1000, 3),
                    user_ms=user, system_ms=system, cpu_tick_ms=tick,
                    rss_peak_bytes=self.rss, fd_peak=self.fds, input_bytes=self.input_bytes,
                    output_bytes=self.output_bytes, stderr_bytes=self.stderr_bytes)

    def close(self):
        if self.child.poll() is None and self.identity is not None and self.stat()[0] == self.identity:
            self.child.kill()
        self.child.wait(timeout=5)
        self.selector.close()
        for stream in (self.child.stdin, self.child.stdout, self.child.stderr):
            stream.close()


@contextlib.contextmanager
def process(binary, args, repo, env):
    proc = Process(binary, args, repo, env)
    try:
        yield proc
    finally:
        proc.close()


def seed(home, count, now, ledger_kind="plain"):
    ledger = home / ".local/state/oms/usage/runs.jsonl"
    ledger.parent.mkdir(parents=True, exist_ok=True)
    ledger.with_suffix(".jsonl.1").unlink(missing_ok=True)
    row = dict(row="run", login="codex", provider="codex", model="gpt-9-astra",
               action="ask", mode="read_only", status="succeeded", failure=None,
               created=now-3, started=now-2, finished=now-1, fallbacks=0,
               verified=None, patch=False, input_tokens=10, output_tokens=5,
               cached_tokens=4, credits=None)
    review = dict(row, action="review")
    if ledger_kind in ("mixed", "reordered"):
        def event(tag, **fields):
            root = "a" * 32
            if ledger_kind == "reordered":
                return dict(request_root=root, row=tag, **fields)
            return dict(row=tag, request_root=root, **fields)

        rows = (row, review,
                event("admission", number=0, created=now-1, estimated_tokens=8000),
                event("remote", gpu_seconds=0, execution_seconds=8, attempt=now-30,
                      preparation_ms=50, transfer_ms=1, allocations=[
                          dict(task=i, submitted=now-30, gpu_seconds=0) for i in range(3)]),
                event("collection", attempt=now-30, collection_ms=120))
    elif ledger_kind == "judged":
        patch = dict(row, action="delegate", mode="write", patch=True)
        rows = (patch, dict(row="applied", at=now), dict(row="verdict", at=now, verdict="rejected"),
                dict(row="undone", at=now), patch)
    else:
        rows = (row,) if ledger_kind == "plain" else (row, review, review, review, review)
    with ledger.open("wb") as out:
        for index in range(count):
            offset = index % len(rows)
            first = index - offset if ledger_kind == "judged" and offset < 4 else index
            out.write(encode(dict(rows[offset], id=f"synthetic-{first}")))
    return ledger.stat().st_size


def route_ok(result, details=False):
    require(result.get("choices") and not result.get("refusal"), "no successful route")
    require(isinstance(result.get("candidates"), list), "missing route candidates")
    if details:
        require(result.get("routes"), "missing detailed routes")


def check_summary(result, count, kind):
    expected = count * 2 // 5 if kind in ("mixed", "reordered", "judged") else count
    if kind == "judged":
        groups = result["summary"]["groups"]
        require(sum(g["patches"] for g in groups) == expected, "patch count mismatch")
        require(sum(g["adopted"]["of"] for g in groups) == count // 5 and
                not any(g["adopted"]["yes"] for g in groups), "verdict or undo lost")
    for field, factor in (("runs", 1), ("input_tokens", 10), ("output_tokens", 5)):
        require(sum(g[field] for g in result["summary"]["groups"]) == expected * factor,
                f"synthetic ledger {field} mismatch")


def ledger_only(binaries, order, repeat, kind):
    for size in (0, 1000, 10000, 100000):
        with tempfile.TemporaryDirectory(prefix="oms-ledger-") as tmp:
            now = int(time.time())
            for side in order:
                home = Path(tmp) / side
                cwd, env = fixture(home)
                length = seed(home, size, now, kind)
                with process(binaries[side], ["serve"], cwd, env) as proc:
                    def counters():
                        lines = (proc.proc / "io").read_text().splitlines()
                        return {k: int(n) for k, n in (line.split(":") for line in lines)
                                if k in ("read_bytes", "write_bytes", "rchar", "syscr")}

                    require(proc.call("initialize", {"protocol_version": 6})["protocol_version"] == 6, "protocol")
                    require(proc.call("providers.list", {"refresh": True, "local_health": False})["providers"], "no providers")
                    for case in ("first", "repeat", "category", "detail", "concurrent", "summary"):
                        request = dict(action="ask", task="Check", cwd=str(cwd), requirements={"preference": "subscription-only"})
                        if case == "category":
                            request["requirements"]["task_kind"] = "bugfix"
                        if case == "detail":
                            request["details"] = True
                        before = counters()
                        proc.reset()
                        if case == "summary":
                            check_summary(proc.call("usage.summary", {"by": "provider"}), size, kind)
                        else:
                            ids = [proc.send("route.resolve", request) for _ in range(2 if case == "concurrent" else 1)]
                            for result in proc.receive(ids):
                                route_ok(result, case == "detail")
                        print(json.dumps(dict(repeat=repeat, side=side, case=case, ledger_rows=size,
                                              ledger=kind, ledger_bytes=length, **proc.metrics(),
                                              **{k: n - before[k] for k, n in counters().items()})), flush=True)
                    proc.call("shutdown", {})
                    proc.finish()


def run(args):
    require(FAKE.is_file() and os.access(FAKE, os.X_OK), "fake provider must be executable")
    binaries = {side: Path(getattr(args, side)).resolve(strict=True)
                for side in ("baseline", "candidate")}
    for binary in binaries.values():
        require(binary.is_file() and os.access(binary, os.X_OK), f"not executable: {binary}")
    for repeat in range(1, args.repeats + 1):
        order = list(binaries) if repeat % 2 else list(reversed(binaries))
        if args.ledger_only:
            ledger_only(binaries, order, repeat, args.ledger)
            continue
        with tempfile.TemporaryDirectory(prefix="oms-route-bench-") as tmp:
            homes = {side: Path(tmp) / side for side in order}
            fixtures = {side: fixture(homes[side]) for side in order}

            def emit(side, case, proc, **extra):
                print(json.dumps(dict(repeat=repeat, side=side, case=case,
                                      **proc.metrics(), **extra)), flush=True)

            for case, command in (("cold.version", ["--version"]),
                                  ("cold.agents", ["--json", "agents"])):
                for side in order:
                    with process(binaries[side], command, *fixtures[side]) as proc:
                        output = proc.finish()
                        require(bool(output.strip()), "empty CLI output")
                        if case == "cold.agents":
                            require(json.loads(output) == [], "expected empty agents list")
                        else:
                            require(output.startswith(b"oms "), "unexpected version output")
                        emit(side, case, proc)

            with contextlib.ExitStack() as stack:
                servers = {}
                for side in order:
                    proc = stack.enter_context(process(binaries[side], ["serve"], *fixtures[side]))
                    servers[side] = proc
                    require(proc.call("initialize", {"protocol_version": 6}).get("protocol_version") == 6,
                            "incompatible RPC protocol")

                def request(side, task):
                    return dict(action="ask", task=task, cwd=str(fixtures[side][0]),
                                requirements={"preference": "subscription-only"})

                for side in order:
                    proc = servers[side]
                    providers = proc.call("providers.list", {"refresh": True, "local_health": False})
                    require(providers.get("providers"), "no fake providers discovered")
                    route_ok(proc.call("route.resolve", request(side, "Warm route")))
                    route_ok(proc.call("route.resolve", dict(request(side, "Warm details"), details=True)), True)

                for case in ("route.resolve", "route.details", "providers.list"):
                    for side in order:
                        proc = servers[side]
                        proc.reset()
                        if case == "providers.list":
                            result = proc.call(case, {"refresh": False, "local_health": False})
                            require(result.get("providers") and result.get("models"), "empty provider catalog")
                        else:
                            details = case == "route.details"
                            result = proc.call("route.resolve", dict(request(side, "Benchmark route"), details=details))
                            route_ok(result, details)
                        emit(side, case, proc)

                for count in (1, 2, 3, 4):
                    for side in order:
                        proc = servers[side]
                        proc.reset()
                        ids = [proc.send("agent.run", dict(request(side, f"FAKE=slow batch {count} worker {i}"),
                                                           provider="codex", timeout_secs=20)) for i in range(count)]
                        runs = proc.receive(ids)
                        require(all(not r.get("duplicate") for r in runs), "duplicate worker request")
                        run_ids = [r["run"]["id"] for r in runs]
                        require(len(set(run_ids)) == count, "worker IDs not distinct")
                        done = proc.receive([proc.send("agent.wait", {"id": ident}) for ident in run_ids])
                        require(all(r["run"]["status"] == "succeeded" and r["run"]["provider"] == "codex"
                                    for r in done), "fake worker failed")
                        emit(side, "workers", proc, workers=count)

                # Warm routing again after dispatch so only the first (smallest)
                # ledger doesn't bear the cost of a post-worker refresh.
                for side in order:
                    proc = servers[side]
                    proc.reset()
                    route_ok(proc.call("route.resolve", request(side, "After workers")))
                now = int(time.time())
                for count in (1000, 10000, 100000):
                    sizes = {side: seed(homes[side], count, now, args.ledger) for side in order}
                    for case in ("route.resolve", "route.details", "usage.summary"):
                        for side in order:
                            proc = servers[side]
                            proc.reset()
                            if case == "usage.summary":
                                check_summary(proc.call(case, {"by": "provider"}), count, args.ledger)
                            else:
                                details = case == "route.details"
                                route_ok(proc.call("route.resolve", dict(request(side, "Ledger route"), details=details)), details)
                            emit(side, case, proc, ledger_rows=count, ledger_bytes=sizes[side], ledger=args.ledger)

                for side in order:
                    proc = servers[side]
                    proc.reset()
                    proc.call("shutdown", {})
                    proc.finish()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--candidate", required=True)
    parser.add_argument("--repeats", type=int, default=10)
    parser.add_argument("--ledger-only", action="store_true")
    parser.add_argument("--ledger", choices=("plain", "many-kinds", "mixed", "reordered", "judged"), default="plain")
    args = parser.parse_args()
    if not 1 <= args.repeats <= 100:
        parser.error("--repeats must be between 1 and 100")
    if not sys.platform.startswith("linux"):
        parser.error("Linux /proc is required")
    try:
        run(args)
    except (RuntimeError, OSError, subprocess.SubprocessError, ValueError, KeyError) as exc:
        print(f"route-bench: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
