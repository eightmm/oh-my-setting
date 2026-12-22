#!/usr/bin/env python3
import json, os, subprocess, sys, tempfile, unittest
from pathlib import Path

HELPER = Path(__file__).resolve().parents[1] / "scripts" / "scratch.py"

CHILD = """
import json, os, pathlib, subprocess, sys
cwd = pathlib.Path.cwd().resolve()
tmp = pathlib.Path(os.environ["TMPDIR"]).resolve()
cargo = pathlib.Path(os.environ["CARGO_TARGET_DIR"]).resolve()
(tmp / "t.txt").write_text("tmp")
(cargo / "c.txt").write_text("cargo")
detached = subprocess.run(["git", "symbolic-ref", "-q", "HEAD"], capture_output=True).returncode != 0
head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
pathlib.Path(sys.argv[1]).write_text(json.dumps({
    "cwd": str(cwd), "tmp": str(tmp), "cargo": str(cargo), "arg": sys.argv[2],
    "a": pathlib.Path("a.txt").read_text(), "detached": detached, "head": head,
    "tmp_dir": tmp.is_dir(), "cargo_dir": cargo.is_dir(),
}))
act = sys.argv[3]
if act == "clean":
    (tmp / "link").symlink_to(pathlib.Path(sys.argv[1]).parent / "cache", target_is_directory=True)
elif act == "hidden":
    subprocess.run(["git", "update-index", "--assume-unchanged", "a.txt"], check=True)
    pathlib.Path("a.txt").write_text("hidden\\n")
    assert not subprocess.check_output(["git", "status", "--porcelain"])
elif act == "dirty": pathlib.Path("a.txt").write_text("dirty\\n")
elif act == "staged":
    pathlib.Path("a.txt").write_text("staged\\n")
    subprocess.run(["git", "add", "a.txt"], check=True)
elif act == "untracked": pathlib.Path("u.txt").write_text("untracked\\n")
elif act == "ignored": pathlib.Path("x.ign").write_text("ignored\\n")
elif act == "commit": subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", "next"], check=True)
elif act == "missing": (tmp / "t.txt").unlink(); tmp.rmdir()
elif act == "sibling": (cwd.parent / "stray").write_text("result")
elif act == "fail": sys.exit(17)
"""


class ScratchTest(unittest.TestCase):
    def setUp(self):
        td = tempfile.TemporaryDirectory()
        self.addCleanup(td.cleanup)
        self.root = Path(td.name).resolve()
        self.repo, self.cache, self.outer_tmp = self.root / "repo", self.root / "cache", self.root / "outer-tmp"
        for d in (self.repo, self.cache, self.outer_tmp): d.mkdir()
        self.keep = self.cache / "unrelated.txt"
        self.keep.write_text("keep\n")
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(HOME=str(self.root), XDG_CONFIG_HOME=str(self.root / 'config'),
                        GIT_CONFIG_NOSYSTEM='1', XDG_CACHE_HOME=str(self.cache), TMPDIR=str(self.outer_tmp))
        self.git("init", "-q")
        for k, v in (("user.email", "t@example.com"), ("user.name", "Test"), ("commit.gpgsign", "false")):
            self.git("config", k, v)
        (self.repo / "a.txt").write_text("init\n")
        (self.repo / ".git" / "info" / "exclude").write_text("*.ign\n")
        self.git("add", "a.txt")
        self.git("commit", "-q", "-m", "init")
        self.head = self.git("rev-parse", "HEAD").stdout.strip()

    def git(self, *args, cwd=None):
        return subprocess.run(["git", *args], cwd=cwd or self.repo, env=self.env, check=True, text=True, capture_output=True, timeout=10)

    def run_scratch(self, action):
        info_file = self.root / f"info-{action}.json"
        cmd = [sys.executable, str(HELPER), "--", sys.executable, "-c", CHILD, str(info_file), "arg1", action]
        res = subprocess.run(cmd, cwd=self.repo, env=self.env, text=True, capture_output=True, timeout=90)
        self.assertTrue(info_file.exists(), f"child did not run (rc={res.returncode}): {res.stderr}")
        return res, json.loads(info_file.read_text())

    def assert_run_env(self, info):
        wt, tmp, cargo = Path(info["cwd"]), Path(info["tmp"]), Path(info["cargo"])
        self.assertEqual((info["arg"], info["a"], info["detached"], info["head"]), ("arg1", "init\n", True, self.head))
        self.assertTrue(info["tmp_dir"] and info["cargo_dir"])
        self.assertEqual(len({self.repo, wt, tmp, cargo, self.outer_tmp}), 5)
        self.assertFalse(tmp.is_relative_to(wt) or cargo.is_relative_to(wt))
        self.assertFalse(tmp.is_relative_to(cargo) or cargo.is_relative_to(tmp))
        self.assertEqual((self.keep.read_text(), (self.repo / "a.txt").read_text()), ("keep\n", "init\n"))
        return wt, tmp, cargo

    def test_clean_success_removes_scratch_and_worktree(self):
        res, info = self.run_scratch("clean")
        self.assertEqual(res.returncode, 0, res.stderr)
        wt, tmp, cargo = self.assert_run_env(info)
        self.assertFalse(wt.exists() or tmp.exists() or cargo.exists() or wt.parent.exists())
        lines = [l for l in self.git("worktree", "list", "--porcelain").stdout.splitlines() if l.startswith("worktree ")]
        self.assertEqual(lines, [f"worktree {self.repo}"])
        meta = self.repo / ".git" / "worktrees"
        self.assertTrue(not meta.exists() or not any(meta.iterdir()))

    def test_missing_tmp_keeps_other_paths_and_child_status(self):
        res, info = self.run_scratch("missing")
        self.assertEqual(res.returncode, 0, res.stderr)
        wt, tmp, cargo = self.assert_run_env(info)
        self.assertFalse(tmp.exists())
        self.assertTrue(wt.is_dir() and (cargo / "c.txt").is_file())

    def test_preserves_on_dirty_states_and_failure(self):
        self.git("config", "core.logAllRefUpdates", "false")
        checks = [
            ("dirty", 0, lambda wt: self.assertEqual((wt / "a.txt").read_text(), "dirty\n")),
            ("hidden", 0, lambda wt: self.assertEqual((wt / "a.txt").read_text(), "hidden\n")),
            ("staged", 0, lambda wt: self.assertEqual((wt / "a.txt").read_text(), "staged\n")),
            ("untracked", 0, lambda wt: self.assertEqual((wt / "u.txt").read_text(), "untracked\n")),
            ("ignored", 0, lambda wt: self.assertEqual((wt / "x.ign").read_text(), "ignored\n")),
            ("commit", 0, lambda wt: self.assertNotEqual(self.git("rev-parse", "HEAD", cwd=wt).stdout.strip(), self.head)),
            ("sibling", 0, lambda wt: self.assertEqual((wt.parent / "stray").read_text(), "result")),
            ("fail", 17, lambda wt: self.assertEqual((wt / "a.txt").read_text(), "init\n")),
        ]
        for action, rc, check in checks:
            with self.subTest(action=action):
                res, info = self.run_scratch(action)
                self.assertEqual(res.returncode, rc, res.stderr)
                wt, tmp, cargo = self.assert_run_env(info)
                self.assertTrue(wt.is_dir())
                self.assertEqual(((tmp / "t.txt").read_text(), (cargo / "c.txt").read_text()), ("tmp", "cargo"))
                check(wt)


if __name__ == "__main__":
    unittest.main()
