#!/usr/bin/env python3
"""Compare `machines` with real Git, synthetic local records and fake SSH on Linux.

Print JSONL. Each arm gets one separate syscall trace, an unreported warm-up
and N timed observations. CPU is the waited process tree, including the time
wrapper and Git, not Python. Run from a checkout containing the fixture commit.
"""
import argparse
import json
import resource
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', required=True, type=Path)
    parser.add_argument('--candidate', required=True, type=Path)
    parser.add_argument('--fixture', help='also exercise a linked worktree and archive this commit as the final repository')
    parser.add_argument('--repeats', type=int, default=8, choices=range(1, 13))
    args = parser.parse_args()
    if not __debug__:
        parser.error('assertions must be enabled')
    if args.fixture is not None and not (12 <= len(args.fixture) <= 64 and all(c in '0123456789abcdef' for c in args.fixture)):
        parser.error('expected a hexadecimal commit ID')
    arms = [('baseline', args.baseline.resolve(strict=True)), ('candidate', args.candidate.resolve(strict=True))]
    with tempfile.TemporaryDirectory(prefix='oms-git-bench-') as tmp:
        measure(Path(tmp), arms, args.fixture, args.repeats)


def measure(home, arms, fixture, repeats):
    repo, tools = home / 'repo', home / 'bin'
    state = home / '.local/state/oms/runs'
    calls, ssh = home / 'calls', home / 'ssh-calls'
    for path in [repo, tools, home / 'far-a', home / '.config/oms']:
        path.mkdir(parents=True)
    (tools / 'ssh').symlink_to(ROOT / 'tests/fake/ssh.sh')
    (tools / 'git').write_text('#!/bin/sh\necho "$1" >> "$HOME/calls"\nexec /usr/bin/git "$@"\n')
    (tools / 'git').chmod(0o755)
    for name in ['tailscale', 'gh', 'systemctl', 'systemd-run', 'claude', 'kiro-cli', 'agy', 'codex', 'pi', 'nvidia-smi']:
        (tools / name).symlink_to('/usr/bin/false')
    (home / '.config/oms/config.toml').write_text('[machines.a]\n')
    env = {'HOME': str(home), 'PATH': f'{tools}:/usr/bin:/bin', 'TMUX_TMPDIR': str(home), 'GIT_CONFIG_NOSYSTEM': '1'}

    def run(*cmd, at=repo):
        p = subprocess.run(cmd, cwd=at, env=env, text=True, capture_output=True, timeout=120)
        assert p.returncode == 0, (cmd, p.stderr[-300:])
        return p.stdout

    def git(*cmd):
        return run('/usr/bin/git', '-c', 'user.name=test', '-c', 'user.email=test@example.invalid', *cmd)

    versions = {label: run(cli, '--version').strip() for label, cli in arms}

    def sample(mode, matches, at=repo):
        rss, trace = home / 'mem', home / 'trace'
        for i in range(repeats + 2):
            for label, cli in arms if i % 2 else reversed(arms):
                calls.write_text('')
                ssh.write_text('')
                prefix = ['/usr/bin/time', '-f', '%M', '-o', rss] if i else [
                    '/usr/bin/strace', '-f', '-qq', '-o', trace, '-e', 'trace=openat,read', '-s', '4']
                before = resource.getrusage(resource.RUSAGE_CHILDREN)
                start = time.perf_counter_ns()
                ended = json.loads(run(*prefix, cli, 'machines', '--json', at=at))['ended']
                elapsed = (time.perf_counter_ns() - start) / 1e6
                assert not ssh.read_text(), 'unexpected SSH during history lookup'
                assert len(ended) == min(count, 10), (files, mode, count, label)
                assert sum('the files here now' in row['line'] for row in ended) == (len(ended) if matches else 0)
                if i == 1:
                    continue
                invocations = len(calls.read_text().splitlines())
                if count == 1 and mode in ('clean', 'untracked'):
                    assert invocations <= (4 if mode == 'clean' else 3), (label, mode, invocations)
                data = dict(files=files, history=count, mode=mode, arm=label, version=versions[label], git=invocations, ssh=0)
                if i:
                    after = resource.getrusage(resource.RUSAGE_CHILDREN)
                    data.update(i=i-1, ms=round(elapsed, 3), max_rss_kib=int(rss.read_text()),
                                user_ms=round(1000 * (after.ru_utime - before.ru_utime), 3),
                                system_ms=round(1000 * (after.ru_stime - before.ru_stime), 3))
                else:
                    with trace.open() as lines:
                        reads = opens = 0
                        for line in lines:
                            opens += line.count('openat(')
                            reads += line.count('read(')
                    data.update(openat=opens, read_syscalls=reads)
                    trace.unlink()
                print(json.dumps(data), flush=True)

    git('init', '-q', '-b', 'oms/fixture')
    last = 0
    for files in [300, 2000, 20000, 100000] + (['OMS'] if fixture else []):
        if files == 'OMS':
            shutil.rmtree(repo / 'src')
            archive = home / 'oms.tar'
            git('-C', ROOT, 'archive', '--format=tar', fixture, '-o', archive)
            run('tar', 'xf', archive)
        else:
            for i in range(last, files):
                path = repo / 'src' / str(i // 500) / str(i)
                path.parent.mkdir(exist_ok=True, parents=True)
                path.write_text(f'{i}\n')
            last = files
        git('add', '-A')
        git('commit', '-qm', str(files))
        count = 0
        sample('clean', False)
        run(arms[0][1], 'on', 'a', '--', 'true')
        original, = state.glob('m*/run.json')
        record = json.loads(original.read_text())
        assert record['id'] == record['remote']['id']
        shutil.rmtree(original.parent)
        extra = repo / 'new.txt'
        for top in [1, 10, 100, 1000]:
            while count < top:
                rid = f'm{count:016x}'
                record['id'] = record['remote']['id'] = rid
                (state / rid).mkdir()
                (state / rid / 'run.json').write_text(json.dumps(record))
                count += 1
            sample('clean', True)
            extra.write_text('x')
            sample('untracked', False)
            extra.unlink()
        if files in (300, 20000, 100000):
            path = repo / 'src/0/0'
            path.write_text('changed')
            sample('unstaged', False)
            git('add', path)
            sample('staged', False)
            # Same working files as HEAD despite a different staged tree.
            staged = git('write-tree')
            path.write_text('0\n')
            sample('stage-undone', True)
            path.write_text('third')
            sample('mixed', False)
            assert staged == git('write-tree') and path.read_text() == 'third'
            git('reset', '--hard', 'HEAD')
        if files == 20000:
            git('rm', '--cached', path)
            path.write_text('different')
            sample('delete-recreate', False)
            git('reset', '--hard', 'HEAD')
            git('mv', path, str(path) + '-new')
            sample('renamed', False)
            git('reset', '--hard', 'HEAD')
            path.chmod(0o755)
            sample('executable-bit', False)
            path.chmod(0o644)
            extra.symlink_to(path)
            sample('symlink', False)
            extra.unlink()
            git('switch', '--detach')
            sample('detached', True)
            git('switch', 'oms/fixture')
            if fixture:
                git('worktree', 'add', '--detach', home / 'linked', 'HEAD')
                sample('linked', True, home / 'linked')
                git('worktree', 'remove', home / 'linked')
        assert not git('status', '--porcelain')
        shutil.rmtree(state)


if __name__ == '__main__':
    main()
