#!/usr/bin/env python3
"""The check wrapper operates on this checkout, not a copy of committed HEAD."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
HELPER = ROOT / 'scripts' / 'scratch.py'


class ScratchTest(unittest.TestCase):
    def setUp(self):
        parent = ROOT / 'target'
        self.assertFalse(parent.is_symlink())
        parent.mkdir(exist_ok=True)
        td = tempfile.TemporaryDirectory(dir=parent)
        self.addCleanup(td.cleanup)
        self.outer = Path(td.name)
        self.repo = self.outer / 'project'
        self.repo.mkdir()
        self.env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_') and k != 'CARGO_TARGET_DIR'}
        self.env.update(HOME=str(self.outer), TMPDIR=str(self.outer), GIT_CONFIG_NOSYSTEM='1')
        subprocess.run(['git', 'init', '-q'], cwd=self.repo, env=self.env, check=True, timeout=10)
        (self.repo / 'original').write_text('not committed')

    def check_command(self, body, flag='--in-place'):
        return subprocess.run([sys.executable, '-I', HELPER, flag, sys.executable, '-I', '-c', body],
                              cwd=self.repo, env=self.env, capture_output=True, text=True, timeout=20)

    def test_no_implicit_change_of_legacy_command_semantics(self):
        result = self.check_command('open("original", "w")', '--')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((self.repo / 'original').read_text(), 'not committed')

    def test_same_checkout_private_temp_and_cleanup(self):
        body = '''
import os, pathlib, sys, tempfile
P = pathlib.Path
assert P('original').read_text() == 'not committed'
assert P(os.environ['CARGO_TARGET_DIR']) == P.cwd() / 'target'
scratch, = P('target').glob('check-*')
assert scratch.samefile(tempfile.gettempdir()) and scratch.samefile('/tmp')
P('/tmp/generated').write_text('private')
P('/tmp/link').symlink_to(P.cwd() / 'original')
try: (P.home() / 'outside').write_text('no')
except OSError: pass
else: raise AssertionError('home was writable')
P('kept').write_text('in place')
'''
        for code in [0, 17]:
            result = self.check_command(body + f'sys.exit({code})')
            self.assertEqual(result.returncode, code, result.stderr)
            self.assertEqual((self.repo / 'kept').read_text(), 'in place')
            self.assertTrue((self.repo / 'original').is_file())
            self.assertFalse(list((self.repo / 'target').iterdir()))
            self.assertFalse((self.repo / '.git/worktrees').exists())
            self.assertFalse((self.outer / 'outside').exists())

    def test_refuses_redirected_output(self):
        self.env['CARGO_TARGET_DIR'] = str(self.outer)
        self.assertNotEqual(self.check_command('pass').returncode, 0)
        (self.repo / 'target').rmdir()
        (self.repo / 'target').symlink_to(self.outer, target_is_directory=True)
        del self.env['CARGO_TARGET_DIR']
        self.assertNotEqual(self.check_command('pass').returncode, 0)


if __name__ == '__main__':
    unittest.main()
