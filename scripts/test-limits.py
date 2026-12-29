#!/usr/bin/env python3
"""Opt-in Linux smoke test using real user scopes, temporary repos, no model."""
import json
import os
import pty
from pathlib import Path
import selectors
import subprocess as sp
import sys
import tempfile

PROBE = r'''
import hashlib, json, os, sys
from pathlib import Path
path = next(line[4:] for line in Path('/proc/self/cgroup').read_text().splitlines() if line.startswith('0::/'))
leaf = Path('/sys/fs/cgroup') / path
project = leaf.parent
pool = project.parent
quota, period = map(int, (pool / 'cpu.max').read_text().split())
assert quota == 4 * period > 0
quota, period = map(int, (project / 'cpu.max').read_text().split())
assert quota == 2 * period > 0
for key, n in [('cpu.weight', 100), ('memory.high', 256 << 20), ('memory.max', 512 << 20), ('pids.max', 64)]:
    assert int((project / key).read_text()) == n, key
if 'memory_swap_max_mib' in (Path(os.environ['XDG_CONFIG_HOME']) / 'oms/config.toml').read_text():
    assert int((project / 'memory.swap.max').read_text()) == 0
assert os.environ['CARGO_BUILD_JOBS'] == '2' and os.environ['RAYON_NUM_THREADS'] == '1'
ids = [hashlib.sha256(bytes(p)).hexdigest()[:16] for p in (leaf, project, pool)]
print(json.dumps([os.getpid(), ids, sys.argv[1:]]), flush=True)
sys.exit(42 if sys.stdin.read(1) == '' else 1)
'''


def check(oms, root, swap):
    cfg = root / 'cfg' / 'oms' / 'config.toml'
    cfg.parent.mkdir(parents=True)
    settings = '[resources]\ncpus=4\nproject_cpus=2\nthreads=2\nmemory_high_mib=256\nmemory_max_mib=512\ntasks_max=64\n'
    if swap:
        settings += 'memory_swap_max_mib=0\n'
    cfg.write_text(settings)
    env = dict(HOME=str(root), PATH='/usr/bin:/bin', XDG_CONFIG_HOME=str(root / 'cfg'),
               XDG_RUNTIME_DIR=os.environ['XDG_RUNTIME_DIR'], GIT_CONFIG_NOSYSTEM='1',
               RAYON_NUM_THREADS='1', CARGO_BUILD_JOBS='16')
    first, other = [root / side / 'demo' for side in ('a', 'b')]
    linked = root / 'linked'

    def git(repo, *args):
        sp.run(['git', '-C', repo, '-c', 'user.name=Test', '-c', 'user.email=t@example.invalid',
                *args], env=env, check=True, timeout=10)

    for repo in (first, other):
        repo.mkdir(parents=True)
        git(repo, 'init', '-q', '-b', 'main')
    git(first, 'commit', '--allow-empty', '-qm', 'test')
    git(first, 'worktree', 'add', '--quiet', '--detach', linked, 'HEAD')
    args = ['a b', '$HOME', '$(echo nope)', '"', '--json', '']
    children, groups = [], []
    try:
        for cwd in [first, first, linked, other]:
            children.append(sp.Popen([oms, 'limit', '--', sys.executable, '-I', '-c', PROBE, *args],
                                     cwd=cwd, env=env, stdin=sp.PIPE, stdout=sp.PIPE))
        for child in children:
            with selectors.DefaultSelector() as ready:
                ready.register(child.stdout, selectors.EVENT_READ)
                assert ready.select(12), 'scope did not start'
            line = child.stdout.readline(4096)
            assert line, 'no report from limited process'
            pid, group, argv = json.loads(line)
            assert pid == child.pid and argv == args
            groups.append(group)
        leaves, projects, pools = zip(*groups)
        assert len(set(leaves)) == 4 and len(set(pools)) == 1
        assert projects[0] == projects[1] == projects[2] != projects[3]
        # Do not replace live limits or start outside the pool on a mismatch.
        conflicts = [('cpus=4', 'cpus=3', 'cpu.max'), ('project_cpus=2', '', 'cpu.max'),
                     ('high_mib=256', 'high_mib=128', 'memory.high'),
                     ('memory_max_mib=512', '', 'memory.max'), ('tasks_max=64', '', 'pids.max')]
        if swap:
            conflicts += [('swap_max_mib=0', 'swap_max_mib=1', 'memory.swap.max'),
                          ('memory_swap_max_mib=0', '', 'memory.swap.max')]
        else:
            # Without swap accounting a requested cap must refuse the launch.
            conflicts += [('tasks_max=64', 'tasks_max=64\nmemory_swap_max_mib=0', 'memory.swap.max')]
        for setting, changed, key in conflicts:
            cfg.write_text(settings.replace(setting, changed))
            failed = sp.run([oms, 'limit', '--', '/usr/bin/touch', 'forbidden'], cwd=first,
                            env=env, stderr=sp.PIPE, timeout=12)
            assert failed.returncode and key.encode() in failed.stderr and not (first / 'forbidden').exists()
    finally:
        for child in children:
            child.stdin.close()
        statuses = [child.wait(timeout=12) for child in children]
    assert statuses == [42] * 4

    cfg.write_text(settings)
    nested = [oms, 'limit', '--', '/bin/sh', '-c', 'cd "$1" && exec "$2" limit -- /usr/bin/true', 'sh']
    for dest in [linked, other]:
        result = sp.run([*nested, dest, oms], cwd=first, env=env, stderr=sp.PIPE, timeout=12)
        assert result.returncode == 0 if dest == linked else result.returncode and b'another project' in result.stderr

    # A normal signal exit, not a wrapper's exit code. A setsid child is
    # still part of the project, just like the account launcher itself.
    cfg.write_text('[accounts.work]\nprovider="codex"\n' + settings)
    codex = root / 'codex'
    codex.write_text('''#!/bin/sh
set -eu
test "$CARGO_BUILD_JOBS" = 2
grep -q '/omscompute.slice/' /proc/self/cgroup
setsid cat /proc/self/cgroup > "$HOME/child.cg"
cmp /proc/self/cgroup "$HOME/child.cg"
kill -TERM $$
''')
    codex.chmod(0o700)
    env['PATH'] = f'{root}:/usr/bin:/bin'
    result = sp.run([oms, 'cli', 'work', '--', 'test'], env=env, cwd=first, timeout=12)
    assert result.returncode == -15

    # Automatic launches: real terminal, fake Pi and one grandchild. Do not
    # attach to the user's tmux or load a real provider.
    (root / '.local/share/oms/pi').mkdir(parents=True)
    pi = root / 'pi'
    pi.write_text('''#!/bin/sh
set -eu
test "$OMP_NUM_THREADS" = 2
grep -q '/omscompute.slice/' /proc/self/cgroup
cat /proc/self/cgroup > "$HOME/self.cg"
/bin/sh -c 'cat /proc/self/cgroup > "$HOME/grand.cg"; :'
''')
    pi.chmod(0o700)
    for n in [3, 2]:
        cfg.write_text('tmux=false\n' + settings.replace('threads=2', f'threads={n}'))
        master, tty = pty.openpty()
        try:
            proc = sp.Popen([oms], cwd=first, env=env, stdin=tty, stdout=tty, stderr=tty)
            status = proc.wait(timeout=12)
        finally:
            os.close(tty)
            os.close(master)
        assert (status == 0) == (n == 2) == (root / 'self.cg').is_file()
    assert (root / 'grand.cg').read_bytes() == (root / 'self.cg').read_bytes()


if __name__ == '__main__':
    if not __debug__ or os.geteuid() == 0 or len(sys.argv) != 2:
        sys.exit('run as a regular user: python3 scripts/test-limits.py /path/to/oms')
    pool = Path(f'/sys/fs/cgroup/user.slice/user-{os.getuid()}.slice/user@{os.getuid()}.service/omscompute.slice')
    if pool.exists():
        sys.exit('run this test without an active OMS pool')
    with tempfile.TemporaryDirectory() as tmp:
        swap = (pool.parent / 'memory.swap.max').is_file()
        check(Path(sys.argv[1]).resolve(strict=True), Path(tmp), swap)
    print('swap cap: checked' if swap else 'swap cap: no kernel support, checked refusal only')
    print('ok: pooled projects, worktrees, limits, conflicting settings, threads, PID, argv, status and fake Pi')
    print('Test slices remain. See docs/usage.md#limit-compute-use before resetting them.')
