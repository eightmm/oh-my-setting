#!/usr/bin/env python3
"""Run a trusted foreground check in this checkout. Never create a worktree."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def run(command):
    root = Path.cwd()
    if not (root / '.git').exists() or root == Path('/') or root == Path.home():
        raise ValueError('run from the project root, not home or a subdirectory')
    target = root / 'target'
    target.mkdir(mode=0o700, exist_ok=True)
    if target.is_symlink() or not target.is_dir():
        raise ValueError('target must be a real directory inside this checkout')
    build = Path(os.environ.get('CARGO_TARGET_DIR') or target).resolve()
    if not build.is_relative_to(target):
        raise ValueError('CARGO_TARGET_DIR must be under this checkout’s target/')
    if not shutil.which('bwrap') or root.is_relative_to('/tmp'):
        raise ValueError('requires bubblewrap and a project outside host /tmp')
    # A private mount gives even hard-coded /tmp paths a short name (Unix sockets)
    # without writing to the host's /tmp. Keep a descriptor to the original parent.
    parent = os.open(target, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        scratch = Path(tempfile.mkdtemp(prefix='check-', dir=target))
        identity = scratch.lstat()
        env = dict(os.environ, TMPDIR='/tmp', TMP='/tmp', TEMP='/tmp', CARGO_TARGET_DIR=str(build),
                   npm_config_cache='/tmp/npm', PYTHONDONTWRITEBYTECODE='1', OMS_CHECK_TEMP=str(scratch))
        # Trusted checks only: same user, same Git index and working files. Not a
        # security boundary for arbitrary programs or services started elsewhere.
        args = ['bwrap', '--die-with-parent', '--ro-bind', '/', '/', '--dev-bind', '/dev', '/dev',
                '--proc', '/proc', '--bind', root, root, '--bind', scratch, '/tmp', '--chdir', root, '--']
        try:
            result = subprocess.run([*args, *command], env=env, timeout=7200, check=False)
        except subprocess.TimeoutExpired:
            print(f'Timed out; inspect {scratch} before removing it.', file=sys.stderr)
            raise
        if not os.path.samestat(identity, os.stat(scratch.name, dir_fd=parent, follow_symlinks=False)):
            raise ValueError('temporary directory replaced; nothing removed')
        shutil.rmtree(scratch.name, dir_fd=parent)
        return result.returncode if result.returncode >= 0 else 128 - result.returncode
    finally:
        os.close(parent)


if __name__ == '__main__':
    if len(sys.argv) < 3 or sys.argv[1] != '--in-place':
        sys.exit('No disposable checkout. This runs on YOUR files: python3 -I scripts/scratch.py --in-place COMMAND [ARG ...]')
    if any(os.getenv(key) for key in ('GIT_DIR', 'GIT_WORK_TREE', 'GIT_INDEX_FILE', 'GIT_COMMON_DIR')):
        sys.exit('run without repository overrides')
    try:
        sys.exit(run(sys.argv[2:]))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'scratch: {error}')
