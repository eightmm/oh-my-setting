#!/usr/bin/env python3
"""List price of recorded trials, from the catalogue that ships with Pi. No price is written here.
usage: price.py TOKENS.csv PI_AI_DIR OUT.csv [catalogue/model ...]   (frozen comparison)
       price.py --audit TOKENS.csv PI_AI_DIR OUT.csv   (observed counters, no imputation)"""
import csv, json, pathlib, re, statistics, sys
from collections import defaultdict
from decimal import Decimal, getcontext
from functools import lru_cache

audit = sys.argv[1:2] == ["--audit"]
tokens, pi_ai, out, *others = sys.argv[2 if audit else 1:]
pi_ai = pathlib.Path(pi_ai)
KINDS = ("input", "cacheRead", "cacheWrite", "output")
# agy and codex do not list prices. codex: Pi's entry for the same plan. agy: the Gemini API
# price of the model without its effort suffix, a stand-in, as Pi's plan entry says 0.
CATALOGUE = {"openai-codex": "openai-codex", "codex": "openai-codex", "agy": "google"}

@lru_cache(maxsize=32)
def cost(name):
    file, model = name.split("/", 1)
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", file) or not model:
        return None
    listed = pi_ai / f"dist/providers/data/{file}.json"
    if not listed.is_file():
        return None
    for models in json.loads(listed.read_text(), parse_float=Decimal if audit else float).values():
        if f"chat:{model}" in models:
            return models[f"chat:{model}"].get("cost")
    return None

def catalogue(row, model):
    provider = row["provider"]
    if provider == "agy":
        model = re.sub("-(low|medium|high)$", "", model)
    return CATALOGUE.get(provider, provider) + "/" + model

def parts(row, rates):
    # Only the original frozen comparison treated missing writes as plain input.
    counts = []
    for key in ("input", "cached", "write", "output"):
        value = row.get(key)
        if not value and audit:
            counts.append(None)
            continue
        if not value and not audit and key == "write" and row["provider"] == "agy":
            value = "0"
        if not re.fullmatch(r"[0-9]{1,20}", value or "") or int(value) >= 2**64:
            raise ValueError(f"unknown or invalid {key}")
        counts.append(int(value))
    total, read, write, output = counts
    fresh = total - read - write if None not in (total, read, write) else None
    if total is not None and (read or 0) + (write or 0) > total:
        raise ValueError("cache exceeds input")
    if audit:
        if total is None and rates.get("tiers"):
            raise ValueError("unknown per-request tier")
        tiers = [t for t in rates.get("tiers", ()) if total > t["inputTokensAbove"]]
        if tiers and row.get("requests") != "1":
            raise ValueError("unknown per-request tier")
        rates = max(tiers, key=lambda t: t["inputTokensAbove"], default=rates)
        # An all-zero catalogue (common for plans and local endpoints) is
        # not evidence that an API equivalent exists. Never infer a missing
        # write count from the rest of the prompt. Independent parts survive.
        prices = [rates.get(k) for k in KINDS]
        valid = [p if type(p) in (int, Decimal) and p >= 0 else None for p in prices]
        if not any(valid):
            raise ValueError("unknown price")
        coverage = ("missing counters" if None in counts else
                    "unknown price component" if None in valid else "complete counters")
        return [Decimal(t) * p / 1000000 if t is not None and p is not None else None
                for t, p in zip((fresh, read, write, output), valid)], coverage
    return [t * rates[k] / 1e6 for t, k in zip((fresh, read, write, output), KINDS)]

def bounds(row, price):
    """Low: the base tier, uncached input as plain input. High: all of it written to a cache, and
    every request in the highest tier this run's total could reach (requests are not recorded)."""
    low = sum(parts(row, price))
    tiers = [t for t in price.get("tiers", []) if int(row["input"]) > t["inputTokensAbove"]]
    top = max(tiers, key=lambda t: t["inputTokensAbove"], default=price)
    return low, sum(parts(row, {**top, "input": max(top["input"], top["cacheWrite"])}))

added = ["price", "uncached_usd", "cached_usd", "write_usd", "output_usd", "usd"]
if audit:
    if others:
        sys.exit("--audit does not simulate other workers")
    getcontext().prec = 50
    with open(tokens, newline="") as src, open(out, "x", newline="") as dest:
        reader = csv.DictReader(src)
        fields = [k for k in reader.fieldnames if k not in added + ["basis", "coverage"]]
        writer = csv.DictWriter(dest, fields + added + ["basis", "coverage"], lineterminator="\n")
        writer.writeheader()
        for row in reader:
            result = {k: row[k] for k in fields}
            provider, served = row["provider"], row.get("served")
            model = served or row["model"]
            basis = "served" if served else "requested only"
            if provider == "agy":
                basis += ", API proxy"
            name = catalogue(row, model) if provider and model and "/" not in provider else ""
            rates = cost(name) if name else None
            try:
                if not rates:
                    raise ValueError("unknown price")
                usd, coverage = parts(row, rates)
                result.update(zip(added[1:], [*usd, sum(usd) if None not in usd else None]))
            except ValueError as error:
                coverage = str(error)
            writer.writerow(result | dict(price=name, basis=basis, coverage=coverage))
    sys.exit(0)

rows = list(csv.DictReader(open(tokens)))
trials = defaultdict(lambda: {"workers": []})
fields = [k for k in rows[0] if k not in added] + added   # its own output can be read again
with open(out, "w") as f:
    w = csv.DictWriter(f, fields, lineterminator="\n")
    w.writeheader()
    for r in rows:
        name = catalogue(r, r["model"])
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
