#!/usr/bin/env python3
"""Run a trusted foreground command in a disposable checkout of committed HEAD."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def git(repo, *args):
    with tempfile.TemporaryFile() as output:
        subprocess.run(["git", "-C", repo, *args], stdin=subprocess.DEVNULL,
                       stdout=output, timeout=60, check=True)
        output.seek(0)
        if args == ("ls-files", "-v"):
            # Git quotes embedded newlines. Inspect index flags one path at
            # a time, even for checkouts with millions of ordinary entries.
            while row := output.readline(65536):
                if not row.startswith(b"H ") or not row.endswith(b"\n"):
                    return row
            return b""
        data = output.read(4 * 1024 * 1024 + 1)
        if len(data) > 4 * 1024 * 1024:
            raise ValueError("git output too large to verify checkout")
        return data.rstrip(b"\n")


def identity(path):
    info = path.lstat()
    return info.st_dev, info.st_ino


def run(command):
    repo = Path.cwd()
    head = git(repo, "rev-parse", "--verify", "HEAD^{commit}").decode("ascii")
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    if not cache.is_absolute():
        raise ValueError("XDG_CACHE_HOME must be absolute")
    parent = cache / "oms" / "scratch"
    parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(dir=parent.resolve()))
    tree, tmp, target = (root / name for name in ("work", "tmp", "target"))
    print(f"Scratch: {root}", file=sys.stderr, flush=True)
    tmp.mkdir()
    target.mkdir()
    git(repo, "worktree", "add", "--quiet", "--detach", tree, head)
    owned = {p: identity(p) for p in (root, tree, tree / ".git", tmp, target)}
    history = git(tree, "reflog", "show", "-1", "--format=%H %gs", "HEAD")
    env = dict(os.environ, TMPDIR=str(tmp), CARGO_TARGET_DIR=str(target))
    result = subprocess.run(command, cwd=tree, env=env, timeout=7200, check=False)
    code = result.returncode
    if code:
        print("Kept failed command's scratch files.", file=sys.stderr)
        return code if code > 0 else 128 - code
    # Never discover victims by name or age. In particular, Git worktree remove
    # alone would discard ignored files. ls-files without excludes includes them.
    try:
        intact = all(identity(p) == original for p, original in owned.items())
    except FileNotFoundError:
        intact = False
    if (not intact
            or any(p not in owned for p in root.iterdir())
            or git(tree, "rev-parse", "--abbrev-ref", "HEAD") != b"HEAD"
            or git(tree, "rev-parse", "HEAD").decode("ascii") != head
            or git(tree, "reflog", "show", "-1", "--format=%H %gs", "HEAD") != history
            or git(tree, "ls-files", "-v")
            or git(tree, "status", "--porcelain=v1", "--untracked-files=no",
                   "--ignore-submodules=none")
            or git(tree, "ls-files", "--others", "--directory", "-z")):
        print("Kept changed scratch checkout and its files.", file=sys.stderr)
        return 0
    git(repo, "worktree", "remove", tree)
    for path in (tmp, target):
        if identity(root) != owned[root] or identity(path) != owned[path]:
            raise ValueError(f"scratch path replaced: {path}")
        shutil.rmtree(path)
    root.rmdir()
    return 0


if __name__ == "__main__":
    if len(sys.argv) < 3 or sys.argv[1] != "--":
        sys.exit("usage: python3 scripts/scratch.py -- COMMAND [ARG ...]")
    if any(os.getenv(key) for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR")):
        sys.exit("run outside Git hooks, without repository overrides")
    os.umask(0o077)
    try:
        sys.exit(run(sys.argv[2:]))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"scratch: {error}")
