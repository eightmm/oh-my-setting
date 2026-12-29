"""`oms web` over a synthetic private store: latency, memory, idle CPU, open pages.
No network beyond loopback, no model. usage: scripts/web-bench.py BINARY_WITH_WEB REPO [PROJECTS] [RECORDS] [IDLE_SECS]"""
import http.client, importlib.util, json, os, signal, subprocess, sys, tempfile, threading, time
from pathlib import Path

BIN, ROOT = sys.argv[1], Path(sys.argv[2])
PROJECTS, RECORDS, IDLE = (int(a) for a in (sys.argv[3:] + ["30", "1000", "60"][len(sys.argv) - 3:]))
spec = importlib.util.spec_from_file_location("rb", ROOT / "scripts/route-bench.py")
rb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rb)


def q(v, p):
    v = sorted(v)
    return round(v[min(len(v) - 1, int(p * len(v)))], 2)


def proc(pid):
    stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    ticks = (int(stat[11]) + int(stat[12])) / os.sysconf("SC_CLK_TCK")
    rss = next(l for l in Path(f"/proc/{pid}/status").read_text().splitlines() if l.startswith("VmRSS"))
    return ticks, int(rss.split()[1]) / 1024


def out(**row):
    print(json.dumps(row | {"load": round(os.getloadavg()[0], 1)}), flush=True)


with tempfile.TemporaryDirectory(prefix="oms-w-") as tmp:
    home = Path(tmp) / "h"
    repo, env = rb.fixture(home)
    log, shim = home / "calls", home / "shim"
    shim.mkdir()
    for tool in ("git", "ssh", "tailscale", "tmux"):
        real = "/usr/bin/git" if tool == "git" else "/usr/bin/false"
        (shim / tool).write_text(f'#!/bin/sh\necho {tool} >> {log}\nexec {real} "$@"\n')
        (shim / tool).chmod(0o755)
    env["PATH"] = f"{shim}:{env['PATH']}"
    env["TMUX_TMPDIR"] = str(home)
    subprocess.run([BIN, "run", "--provider", "codex", "--action", "ask", "hello"], cwd=repo, env=env, capture_output=True)
    runs = home / ".local/state/oms/runs"
    seed = json.loads(next(runs.glob("*/run.json")).read_text())
    for i in range(PROJECTS):
        (home / f"p{i}/.git").mkdir(parents=True)
        (home / f"p{i}/.git/HEAD").write_text("ref: refs/heads/main\n")
    now = time.time()
    for k in range(RECORDS):
        at = now - 3600 - k * 5
        ident = f"r{int(at * 1e6):x}{k & 0xfff:03x}"
        (runs / ident).mkdir(mode=0o700)
        row = dict(seed, id=ident, created_at=int(at), started_at=int(at), finished_at=int(at) + 3, cwd=str(home / f"p{k % PROJECTS}"))
        (runs / ident / "run.json").write_text(json.dumps(row))
    server = subprocess.Popen([BIN, "--json", "web", "--port", "0"], cwd=repo, env=env, stdout=subprocess.PIPE, text=True)
    try:
        said = json.loads(server.stdout.readline())
        port = int(said["url"].split(":")[2].split("/")[0])
        c = http.client.HTTPConnection("127.0.0.1", port)
        c.request("POST", "/api/v1/login", json.dumps({"code": said["code"]}), {"Content-Type": "application/json"})
        r = c.getresponse()
        r.read()
        assert r.status == 200, r.status
        cookie = {"Cookie": r.getheader("set-cookie").split(";")[0]}

        def get(path, conn):
            t = time.monotonic()
            conn.request("GET", path, headers=cookie)
            r = conn.getresponse()
            body = r.read()
            assert r.status == 200, (path, r.status, body[:200])
            return (time.monotonic() - t) * 1000, len(body)

        def series(name, path, n, pause):
            conn = http.client.HTTPConnection("127.0.0.1", port)
            v = []
            for _ in range(n):
                time.sleep(pause)
                ms, size = get(path, conn)
                v.append(ms)
            out(case=name, path=path, n=n, p50=q(v, 0.5), p95=q(v, 0.95), max=round(max(v), 2), bytes=size, projects=PROJECTS, records=RECORDS)

        conn = http.client.HTTPConnection("127.0.0.1", port)
        first, _ = get("/api/v1/overview", conn)
        ident = json.loads((conn.request("GET", "/api/v1/projects", headers=cookie), conn.getresponse().read())[1])["projects"][0]["id"]
        out(case="first overview", ms=round(first, 1))
        series("overview, snapshot older than 2 s", "/api/v1/overview", 12, 2.2)
        for path in ("overview", "inbox", f"projects/{ident}/runs", "machines", "jobs", "usage"):
            series("again at once", f"/api/v1/{path}", 100, 0)
        out(case="after requests", rss_mib=round(proc(server.pid)[1], 1))
        # Idle without a page, then with five.
        time.sleep(3)
        for pages in (0, 5):
            socks = []
            for _ in range(pages):
                s = http.client.HTTPConnection("127.0.0.1", port)
                s.request("GET", "/api/v1/stream", headers=cookie)
                socks.append((s, s.getresponse()))
            log.unlink(missing_ok=True)
            a, t = proc(server.pid)[0], time.monotonic()
            time.sleep(IDLE)
            b, rss = proc(server.pid)
            calls = log.read_text().split() if log.exists() else []
            out(case="idle", pages=pages, seconds=IDLE, cpu_percent=round(100 * (b - a) / (time.monotonic() - t), 3), rss_mib=round(rss, 1), calls={w: calls.count(w) for w in set(calls)})
        # How soon the five pages hear that a run changed.
        heard = []

        def listen(r, i):
            while True:
                line = r.fp.readline()
                if not line or (line.startswith(b"data:") and wanted in line):
                    heard.append(time.monotonic())
                    return

        target = max(runs.iterdir(), key=lambda d: (d / "run.json").stat().st_mtime)
        lags = []
        for k in range(10):
            wanted = target.name.encode()
            heard.clear()
            threads = [threading.Thread(target=listen, args=(r, i), daemon=True) for i, (_, r) in enumerate(socks)]
            [x.start() for x in threads]
            row = json.loads((target / "run.json").read_text())
            row["finished_at"] = int(time.time()) + k
            new = target / "run.json.new"
            new.write_text(json.dumps(row))
            t = time.monotonic()
            os.replace(new, target / "run.json")
            [x.join(10) for x in threads]
            lags += [h - t for h in heard]
            time.sleep(1.2)
        out(case="change to event", pages=5, n=len(lags), expected=50, p50_s=q(lags, 0.5) if lags else None, p95_s=q(lags, 0.95) if lags else None)
        # Fifty runs at work, one of which writes: its record each second and output between.
        stat = Path(f"/proc/{os.getpid()}/stat").read_text().rsplit(")", 1)[1].split()
        me = {"pid": os.getpid(), "started": stat[19]}
        live = []
        for k in range(50):
            ident = f"rlive{k:02}"
            (runs / ident).mkdir(mode=0o700)
            row = dict(seed, id=ident, status="running", owner=me, created_at=int(time.time()), started_at=int(time.time()), finished_at=None, cwd=str(home / f"p{k % PROJECTS}"))
            (runs / ident / "run.json").write_text(json.dumps(row))
            live.append((ident, row))
        line = b"step 000000000: loss 0.123 of a long training log, padded to a hundred bytes ........................\n"
        text = runs / "rlive00/log-0"
        with open(text, "wb") as f:
            for _ in range(100):
                f.write(line * ((1 << 20) // len(line)))
        size = text.stat().st_size
        for s, r in socks:
            s.close()
        time.sleep(3)
        socks = []
        for i in range(5):
            s = http.client.HTTPConnection("127.0.0.1", port)
            s.request("GET", "/api/v1/stream?run=rlive00", headers=cookie)
            socks.append((s, s.getresponse()))
        for name, path in (("last page of 100 MiB", "output"), ("first page of 100 MiB", "output?offset=0")):
            series(name, f"/api/v1/runs/rlive00/{path}", 100, 0)
        stop = threading.Event()
        wrote = {}

        def work():
            k = 0
            with open(text, "ab", buffering=0) as f:
                while not stop.is_set():
                    f.write(line * 20)
                    wrote[f.tell()] = time.monotonic()
                    for ident, row in live[k % 50 : k % 50 + 5]:
                        row["seq"] = k
                        new = runs / ident / "run.json.new"
                        new.write_text(json.dumps(row))
                        os.replace(new, runs / ident / "run.json")
                    k += 5
                    time.sleep(0.2)

        lags, events = [], [0] * 5

        def follow(r, i):
            while line_ := r.fp.readline():
                if line_.startswith(b"event:"):
                    events[i] += 1
                if line_.startswith(b"data:") and b'"end"' in line_:
                    end = json.loads(line_[5:])["end"]
                    if end in wrote:
                        lags.append(time.monotonic() - wrote[end])

        threads = [threading.Thread(target=follow, args=(r, i), daemon=True) for i, (_, r) in enumerate(socks)]
        [x.start() for x in [*threads, threading.Thread(target=work, daemon=True)]]
        a, t = proc(server.pid)[0], time.monotonic()
        slow, conn = [], http.client.HTTPConnection("127.0.0.1", port)
        while time.monotonic() - t < IDLE:
            time.sleep(1)
            slow.append(get("/api/v1/overview", conn)[0])
        b, rss = proc(server.pid)
        out(case="50 runs at work, 5 pages", seconds=IDLE, cpu_percent=round(100 * (b - a) / (time.monotonic() - t), 2), rss_mib=round(rss, 1), log_mib=round(size / 2**20), events=events, output_heard_p50_s=q(lags, 0.5) if lags else None, output_heard_p95_s=q(lags, 0.95) if lags else None, overview_p50=q(slow, 0.5), overview_p95=q(slow, 0.95))
        stop.set()
        a = time.monotonic()
        server.send_signal(signal.SIGTERM)
        server.wait(10)
        out(case="stop", seconds=round(time.monotonic() - a, 2), exit=server.returncode)
    finally:
        if server.poll() is None:
            server.kill()
