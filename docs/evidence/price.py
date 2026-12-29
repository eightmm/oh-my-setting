#!/usr/bin/env python3
"""List price of recorded trials, from the catalogue that ships with Pi. No price is written here.
usage: price.py TOKENS.csv PI_AI_DIR OUT.csv [catalogue/model ...]   (the models to try as workers)"""
import csv, json, pathlib, re, statistics, sys
from collections import defaultdict

tokens, pi_ai, out, *others = sys.argv[1:]
pi_ai = pathlib.Path(pi_ai)
KINDS = ("input", "cacheRead", "cacheWrite", "output")
# agy and codex do not list prices. codex: Pi's entry for the same plan. agy: the Gemini API
# price of the model without its effort suffix, a stand-in, as Pi's plan entry says 0.
CATALOGUE = {"openai-codex": "openai-codex", "codex": "openai-codex", "agy": "google"}

def cost(name):
    file, model = name.split("/", 1)
    listed = pi_ai / f"dist/providers/data/{file}.json"
    for models in json.loads(listed.read_text()).values() if listed.exists() else ():
        if f"chat:{model}" in models:
            return models[f"chat:{model}"]["cost"]
    return None

def parts(row, rates):
    n = {k: int(row[k] or 0) for k in ("input", "cached", "write", "output")}
    fresh = n["input"] - n["cached"] - n["write"]
    assert fresh >= 0
    return [t * rates[k] / 1e6 for t, k in zip((fresh, n["cached"], n["write"], n["output"]), KINDS)]

def bounds(row, price):
    """Low: the base tier, uncached input as plain input. High: all of it written to a cache, and
    every request in the highest tier this run's total could reach (requests are not recorded)."""
    low = sum(parts(row, price))
    tiers = [t for t in price.get("tiers", []) if int(row["input"]) > t["inputTokensAbove"]]
    top = max(tiers, key=lambda t: t["inputTokensAbove"], default=price)
    return low, sum(parts(row, {**top, "input": max(top["input"], top["cacheWrite"])}))

rows = list(csv.DictReader(open(tokens)))
trials = defaultdict(lambda: {"workers": []})
added = ["price", "uncached_usd", "cached_usd", "write_usd", "output_usd", "usd"]
fields = [k for k in rows[0] if k not in added] + added   # its own output can be read again
with open(out, "w") as f:
    w = csv.DictWriter(f, fields, lineterminator="\n")
    w.writeheader()
    for r in rows:
        name = CATALOGUE[r["provider"]] + "/" + (re.sub("-(low|medium|high)$", "", r["model"]) if r["provider"] == "agy" else r["model"])
        usd = parts(r, cost(name))
        w.writerow(r | dict(zip(fields[-6:], [name, *(f"{x:.6f}" for x in usd), f"{sum(usd):.6f}"])))
        t = trials[r["task"], int(r["repeat"]), r["arm"]]
        if r["part"] == "main":
            t["main"], t["row"] = usd, r
        else:
            t["workers"].append((r, sum(usd)))

published = {"native": (301853, 0, 26361, 240763), "baseline": (927118, 802490, 63911, 1463881), "candidate": (972681, 1033637, 66220, 1700308)}
for arm, want in published.items():   # docs/evidence/natural-2d94178a.csv
    n = lambda part, k: sum(int(r[k]) for r in rows if r["arm"] == arm and r["part"] == part)
    assert want == (n("main", "input"), n("worker", "input"), n("main", "output") + n("worker", "output"), n("main", "cached") + n("worker", "cached"))
print("prices:", "pi-ai", json.loads((pi_ai / "package.json").read_text())["version"])
total = lambda t: sum(t["main"]) + sum(u for _, u in t["workers"])
def line(label, ts):
    if not ts: return
    mains = [sum(t["main"]) for t in ts]
    split = [sum(t["main"][i] for t in ts) for i in range(4)]
    work = sum(u for t in ts for _, u in t["workers"])
    print(f"{label:<34} n={len(ts):<2} total ${sum(map(total, ts)):.3f} median ${statistics.median(map(total, ts)):.4f} main ${sum(mains):.3f} "
          f"(uncached {split[0]:.3f} cached {split[1]:.3f} write {split[2]:.3f} output {split[3]:.3f}) workers ${work:.3f}")
arms = ("native", "baseline", "candidate")
for arm in arms:
    line(arm, [t for k, t in trials.items() if k[2] == arm])
for arm in arms[1:]:
    for label, used in (("with workers", True), ("without", False)):
        pick = [k for k, t in trials.items() if k[2] == arm and bool(t["workers"]) == used]
        line(f"{arm}, {label}", [trials[k] for k in pick])
        line("  native, same task and repeat", [trials[k[0], k[1], "native"] for k in pick])
for arm in arms:
    line(f"settlement, {arm}", [t for k, t in trials.items() if k[2] == arm and k[0] == "v08"])
for arm in arms:
    known = lambda pick: sum(sum(t["main"]) + sum(u for r, u in t["workers"] if r["provider"] != "agy") for k, t in trials.items() if k[2] == arm and pick(k))
    print(f"{arm}: without agy, whose price is a stand-in ${known(lambda k: True):.3f}, settlement ${known(lambda k: k[0] == 'v08'):.3f}")
extra = [(int(t["row"]["requests"]) - int(trials[k[0], k[1], "native"]["row"]["requests"]), len(t["workers"])) for k, t in trials.items() if t["workers"]]
print(f"extra main requests against native, trials with workers: {[e for e, _ in extra]}, {sum(e for e, _ in extra) / sum(n for _, n in extra):.2f} per worker")
for provider in ("agy", "codex"):
    ws = [(r, u) for t in trials.values() for r, u in t["workers"] if r["provider"] == provider]
    print(f"worker {provider}: n={len(ws)} total ${sum(u for _, u in ws):.3f} median ${statistics.median(u for _, u in ws):.4f}")

print("\nOMS text in the first request, resent with each later one (a lower bound):")
for arm in arms[1:]:
    extra = []
    for (task, repeat, a), t in trials.items():
        if a != arm: continue
        first = int(t["row"]["first_input"]) - int(trials[task, repeat, "native"]["row"]["first_input"])
        p = cost(f"{t['row']['provider']}/{t['row']['model']}")
        extra.append(first * (p["input"] + p["cacheRead"] * (int(t["row"]["requests"]) - 1)) / 1e6)
    print(f"  {arm}: ${sum(extra):.3f} in {len(extra)} trials, median ${statistics.median(extra):.4f}")

print("\nThe same worker tokens at another price, against native on the same task and repeat:")
used = [(k, t) for k, t in trials.items() if t["workers"]]
gaps = [sum(t["main"]) - total(trials[k[0], k[1], "native"]) for k, t in used]
print("  worker free: OMS main minus native", " ".join(f"{k[0]}/{k[2][:4]}/{k[1]}:{g:+.3f}" for (k, _), g in zip(used, gaps)), f"cheaper {sum(g < 0 for g in gaps)}/{len(gaps)}")
per = {p: [r for _, t in used for r, _ in t["workers"] if r["provider"] == p and r["task"] == "v08"] for p in ("agy", "codex")}
for name in others:
    price = cost(name)
    if not price:
        print(f"  {name:<30} unknown price")
        continue
    both = [[sum(bounds(r, price)[i] for r, _ in t["workers"]) for _, t in used] for i in (0, 1)]
    settle = [i for i, (k, _) in enumerate(used) if k[0] == "v08"]
    native = statistics.mean(total(trials[used[i][0][0], used[i][0][1], "native"]) for i in settle)
    main = statistics.mean(sum(used[i][1]["main"]) for i in settle)
    pair = [statistics.mean(c[i] for i in settle) for c in both]
    one = ", ".join(f"{p} {statistics.median(bounds(r, price)[0] for r in rs):.3f}-{statistics.median(bounds(r, price)[1] for r in rs):.3f}" for p, rs in per.items())
    need = " to ".join("impossible" if native < c else f"{100 * (1 - (native - c) / main):.0f}%" for c in pair)
    print(f"  {name:<30} cheaper {sum(g + c < 0 for g, c in zip(gaps, both[0]))}/{len(used)}; settlement: median run ${one}; both runs ${pair[0]:.3f}-{pair[1]:.3f}; main must fall by {need}")
v8 = [total(t) for k, t in trials.items() if k[2] == "native" and k[0] == "v08"]
six = [t["main"] for k, t in trials.items() if t["workers"] and k[0] == "v08"]
alone = [t["main"] for k, t in trials.items() if k[2] == "native" and k[0] == "v08"]
for label, ms in (("native", alone), ("OMS", six)):
    print(f"  settlement main, {label} n={len(ms)}: mean ${statistics.mean(map(sum, ms)):.3f} = input {statistics.mean(m[0] + m[1] + m[2] for m in ms):.3f} + output {statistics.mean(m[3] for m in ms):.3f}")
print(f"  native settlement mean ${statistics.mean(v8):.4f}, a third ${statistics.mean(v8) / 3:.4f}")
