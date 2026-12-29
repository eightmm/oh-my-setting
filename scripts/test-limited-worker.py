#!/usr/bin/env python3
"""Opt-in Linux test: `oms limit -- oms run` with a fake codex. Needs systemd and bwrap."""
import json
import os
import re
import subprocess as sp
import sys
import tempfile
from pathlib import Path

FAKE = Path(__file__).resolve().parent.parent / 'tests' / 'fake'
# The provider fake records the worker's environment; this adds its cgroup.
CODEX = '''#!/bin/sh
[ "${1-}" != exec ] || cat /proc/self/cgroup >"$HOME/cgroup"
exec "$HOME/fake/codex" "$@"
'''
SCOPED = r'/omscompute\.slice/omscompute-[^/]+\.slice/omswork%sx[0-9]+\.scope$'


def check(oms, home, pool):
    bin_, fake, repo = home / 'bin', home / 'fake', home / 'repo'
    for path in (bin_, fake, repo, home / '.config/oms'):
        path.mkdir(parents=True)
    (home / '.config/oms/config.toml').write_text('[resources]\ncpus=2\nthreads=2\n')
    (fake / 'codex').symlink_to(FAKE / 'provider.sh')
    (bin_ / 'codex').write_text(CODEX)
    (bin_ / 'codex').chmod(0o700)
    # Shadow every other program OMS might look for, as the Rust test rig does.
    for name in ('claude', 'agy', 'kiro-cli', 'pi'):
        (bin_ / name).symlink_to(FAKE / 'provider.sh')
    for name in ('systemd-run', 'systemctl'):
        (bin_ / name).symlink_to(FAKE / 'systemd.sh')
    for name in ('gh', 'tailscale'):
        (bin_ / name).symlink_to('/usr/bin/false')
    env = dict(HOME=str(home), PATH=f'{bin_}:/usr/bin:/bin', TMUX_TMPDIR=str(home),
               XDG_RUNTIME_DIR=os.environ['XDG_RUNTIME_DIR'], GIT_CONFIG_NOSYSTEM='1',
               CARGO_BUILD_JOBS='16', RAYON_NUM_THREADS='1')
    (repo / 'a.txt').write_text('hello\n')
    for args in (['init', '-q'], ['add', '.'], ['commit', '-qm', 'test']):
        sp.run(['git', '-C', repo, '-c', 'user.name=t', '-c', 'user.email=t@example.invalid',
                *args], env=env, check=True, timeout=10)

    # Runs in the OMS sandbox, which has its own PID namespace but the same cgroup.
    verify = (f"grep -E '{SCOPED % '[0-9]+'}' /proc/self/cgroup || {{ echo no-scope; exit 1; }}; "
              'echo "threads=$CARGO_BUILD_JOBS/$RAYON_NUM_THREADS"; '
              'test "$CARGO_BUILD_JOBS/$RAYON_NUM_THREADS" = 2/1')
    run = sp.Popen([oms, 'limit', '--', oms, '--json', 'run', '--action', 'delegate', '--write',
                    '--provider', 'codex', '--timeout', '60', '--verify', verify, 'FAKE=edit'],
                   cwd=repo, env=env, stdin=sp.DEVNULL, stdout=sp.PIPE, stderr=sp.PIPE, text=True)
    try:
        out, err = run.communicate(timeout=120)
    finally:
        if run.poll() is None:
            run.kill()
            run.wait(timeout=5)
    assert run.returncode == 0, (run.returncode, out[:600], err[:600])

    # `oms limit` execs `oms run`, so the scope bears the PID started here.
    group = (home / 'cgroup').read_text().strip()
    assert re.search(SCOPED % run.pid, group), group
    quota, period = map(int, (pool / 'cpu.max').read_text().split())
    assert quota == 2 * period, (quota, period)
    seen = dict(line.split('=', 1) for line in (home / 'env.codex').read_text().splitlines()
                if '=' in line)
    got = [seen.get(key) for key in ('CARGO_BUILD_JOBS', 'RAYON_NUM_THREADS')]
    assert got == ['2', '1'], f'worker CARGO_BUILD_JOBS/RAYON_NUM_THREADS: {got}'
    verified = json.loads(out)['run'].get('verified')
    assert verified and verified['passed'], f'verify: {verified or out}'


if __name__ == '__main__':
    if not __debug__ or os.geteuid() == 0 or len(sys.argv) != 2:
        sys.exit('as a regular user: python3 -IB scripts/test-limited-worker.py PATH_TO_OMS')
    user = f'user.slice/user-{os.getuid()}.slice/user@{os.getuid()}.service'
    pool = Path('/sys/fs/cgroup') / user / 'omscompute.slice'
    if pool.exists():
        sys.exit('omscompute.slice already exists; this test needs to create its own')
    with tempfile.TemporaryDirectory() as tmp:
        check(str(Path(sys.argv[1]).resolve(strict=True)), Path(tmp).resolve(), pool)
    print('ok: limited worker and verify have the scope and thread counts')
    print('Test slices remain. See docs/usage.md#limit-compute-use before resetting them.')
