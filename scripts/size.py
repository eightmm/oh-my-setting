#!/usr/bin/env python3
"""Count tracked physical lines of a trusted git revision, by category.

usage: scripts/size.py [REV] [--json]     (REV defaults to HEAD)
"""
import argparse
import json
import re
import subprocess
from pathlib import Path

PRODUCT = ("core_rust", "cli_rust", "src_shell", "pi_ts", "web_ui")
# Of others: counted, but in no sum.
VENDORED = tuple(f"crates/oms-cli/src/web/ui/{name}/" for name in ("3dmol", "katex", "xterm"))
CATEGORIES = PRODUCT + ("rust_tests", "external_tests", "docs", "evidence",
                        "build_scripts", "other", "vendored")
BUILD_NAMES = {"Cargo.toml", "Cargo.lock", "build.rs", "rust-toolchain.toml",
               "package.json", "package-lock.json", "tsconfig.json", ".node-version"}

# Comments and literals are matched so that brackets inside them are skipped.
RUST_TOKEN = re.compile(
    rb'//[^\n]*|/\*.*?\*/|\b[bc]?r(#*)".*?"\1|"(?:\\.|[^"\\])*"'
    rb"|'(?:\\[^\n]+?|[^'\\\n]{1,4})'|([{(\[])|([})\]])|(;)", re.S)
CFG_TEST = re.compile(rb"^[ \t]*#\[cfg\(test\)\]", re.M)


def git(repo, *args, data=None):
    command = ["git", "--no-replace-objects", "-C", str(repo), *args]
    return subprocess.run(command, input=data, stdout=subprocess.PIPE, check=True, timeout=30).stdout


def item_end(source, start):
    """Offset just past the item that begins at start."""
    depth = 0
    for token in RUST_TOKEN.finditer(source, start):
        if token[2]:
            depth += 1
        elif token[3]:
            depth -= 1
            if depth == 0 and token[3] == b"}":
                return token.end()
        elif token[4] and depth == 0:
            return token.end()
    raise ValueError("unterminated #[cfg(test)] item")


def inline_test_lines(source):
    """Lines held by #[cfg(test)] items, attribute included."""
    lines, end = 0, 0
    for match in CFG_TEST.finditer(source):
        if match.start() >= end:
            end = item_end(source, match.end())
            lines += len(source[match.start():end].splitlines())
    return lines


def category(path):
    parts = path.split("/")
    name = parts[-1]
    if path.startswith(VENDORED):
        return "vendored"
    if path.startswith("docs/evidence/") or path == "docs/paired-144.csv":
        return "evidence"
    if parts[0] == "tests" or (parts[0] in ("crates", "extensions") and "tests" in parts[2:-1]):
        return "external_tests"
    crate = parts[1] if parts[0] == "crates" and parts[2:3] == ["src"] else None
    if crate and name.endswith(".rs"):
        if name == "tests.rs" or "tests" in parts[3:-1]:
            return "rust_tests"
        return {"oms-core": "core_rust", "oms-cli": "cli_rust"}.get(crate, "other")
    if path.startswith("crates/oms-cli/src/web/ui/") and name.endswith((".js", ".css", ".html", ".webmanifest")):
        return "web_ui"
    if crate and name.endswith(".sh"):
        return "src_shell"
    if path.startswith("extensions/pi/src/") and name.endswith(".ts"):
        return "pi_ts"
    if parts[0] in ("scripts", ".github") or name in BUILD_NAMES:
        return "build_scripts"
    if parts[0] == "docs" or name.endswith(".md"):
        return "docs"
    return "other"


def audit(repo, revision):
    commit = git(repo, "rev-parse", "--verify", "--end-of-options",
                 revision + "^{commit}").decode().strip()
    entries, size = [], 0
    for record in git(repo, "ls-tree", "-rlz", "--full-tree", commit).split(b"\0"):
        if record:
            meta, path = record.split(b"\t", 1)
            _mode, kind, oid, length = meta.split()
            if kind == b"blob":  # submodules have no lines here
                size += int(length)
                if size > 64 << 20 or len(entries) >= 10000:
                    raise ValueError("tree exceeds 64 MiB or 10,000 files")
                entries.append((path.decode("utf-8", "backslashreplace"), oid))
    batch = git(repo, "cat-file", "--batch", data=b"".join(oid + b"\n" for _, oid in entries))

    totals = dict.fromkeys(CATEGORIES, 0)
    production, offset = [], 0
    for path, _ in entries:
        newline = batch.index(b"\n", offset)
        size = int(batch[offset:newline].split()[2])
        blob = batch[newline + 1:newline + 1 + size]
        offset = newline + size + 2
        # Keep binary assets in the file count, not arbitrary newlines in their contents.
        kind, lines = category(path), 0 if b"\0" in blob else len(blob.splitlines())
        if kind in ("core_rust", "cli_rust"):
            tests = inline_test_lines(blob)
            totals["rust_tests"] += tests
            lines -= tests
        totals[kind] += lines
        if kind in PRODUCT:
            production.append({"path": path, "lines": lines})

    production.sort(key=lambda row: (-row["lines"], row["path"]))
    return {
        "revision": commit,
        "files": len(entries),
        "total": sum(totals.values()) - totals["vendored"],
        "product": sum(totals[kind] for kind in PRODUCT),
        "tests_and_fixtures": totals["rust_tests"] + totals["external_tests"],
        "categories": totals,
        "largest_production_files": production[:10],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("revision", nargs="?", default="HEAD", help="trusted git revision")
    parser.add_argument("--json", action="store_true", help="print JSON")
    args = parser.parse_args()
    try:
        report = audit(Path(__file__).resolve().parent.parent, args.revision)
    except (ValueError, subprocess.TimeoutExpired) as error:
        parser.exit(1, f"size.py: {error}\n")
    except subprocess.CalledProcessError as error:
        parser.exit(1, f"size.py: git failed with status {error.returncode}\n")
    if args.json:
        print(json.dumps(report, indent=2))
        return
    print(f"revision {report['revision']}")
    for key in ("files", "total", "product", "tests_and_fixtures"):
        print(f"{report[key]:>8}  {key}")
    print("\ncategories")
    for key, lines in report["categories"].items():
        print(f"{lines:>8}  {key}")
    print("\nlargest production files (inline tests excluded)")
    for row in report["largest_production_files"]:
        print(f"{row['lines']:>8}  {row['path']}")


if __name__ == "__main__":
    main()
