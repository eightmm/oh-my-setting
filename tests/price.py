"""Offline receipt checks. The fixture catalogue is not a production price table."""
import csv
from decimal import Decimal
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

root = Path(__file__).resolve().parents[1]
price = root / "docs/evidence/price.py"
with TemporaryDirectory() as tmp:
    base = Path(tmp)
    data = base / "dist/providers/data"
    data.mkdir(parents=True)
    rates = dict(input=2, cacheRead=0.1, cacheWrite=3, output=5)
    tiers = [dict(rates, inputTokensAbove=100, input=4)]
    (data / "test.json").write_text(json.dumps({"test": {
        "chat:requested": {"cost": rates}, "chat:actual": {"cost": dict(rates, input=1, tiers=tiers)},
        "chat:unpriced": {"cost": dict.fromkeys(rates, 0)},
        "chat:partial": {"cost": dict(rates, cacheWrite=None)},
    }}))
    row = dict(provider="test", model="requested", served="actual", requests=1,
               input=100, cached=10, write=20, output=5, usd="999")
    changes = [dict(), dict(input=101), dict(served=""), dict(input=0, cached=0, write=0, output=0),
               *(dict(cached=n, write=0) for n in (0, 50, 95)),
               dict(served="unpriced"), dict(served="partial"),
               dict(input=101, requests=2), dict(input=29), dict(output=-1), dict(served="missing"),
               dict(input=2**64), *({k: ""} for k in ("input", "cached", "write", "output"))]
    src, out = base / "input.csv", base / "audit.csv"
    with src.open("w") as f:
        writer = csv.DictWriter(f, row.keys())
        writer.writeheader()
        writer.writerows(row | change for change in changes)
    subprocess.run([sys.executable, "-IB", price, "--audit", src, base, out], check=True, timeout=10)
    with out.open() as f:
        rows = list(csv.DictReader(f))
    assert len(rows) == len(changes)
    assert [Decimal(r["usd"]) * 1_000_000 for r in rows[:4]] == [156, 370, 226, 0]
    assert rows[2]["basis"] == "requested only"
    assert [Decimal(r["usd"]) * 1_000_000 for r in rows[4:7]] == [125, 80, Decimal("39.5")]
    assert all(not r["usd"] and r["coverage"] != "complete counters" for r in rows[7:])
    assert rows[7]["coverage"] == "unknown price" and not rows[7]["output_usd"]
    assert rows[8]["uncached_usd"] and not rows[8]["write_usd"]
    missing_write = rows[-2]
    assert not missing_write["uncached_usd"] and not missing_write["write_usd"]
    assert Decimal(missing_write["cached_usd"]) == Decimal("0.000001")
    assert Decimal(missing_write["output_usd"]) == Decimal("0.000025")
