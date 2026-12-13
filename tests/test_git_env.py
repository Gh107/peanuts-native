"""The tests that make their own git repositories leave the real one alone, even under an inherited GIT_DIR and GIT_WORK_TREE.

A hook or a tool that sets GIT_DIR passes it on to the tests it runs. A `git config user.name` in a test's temporary repository then wrote the
test identity into the real repository's config, and every later commit there carried it. Each test below runs with GIT_DIR and GIT_WORK_TREE
pointing at a scratch repository, which must come out unchanged: the same config, no commit.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TESTS = ['tests/test_check_publish.py', 'tests/test_pr_checks_publish.py', 'dm/tools/tests/test_pr_risk.py']


@unittest.skipUnless(shutil.which('git') and shutil.which('sh'), 'needs git and sh')
class InheritedGitDir(unittest.TestCase):
    def test_scratch_repository_untouched(self):
        scratch = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, scratch, ignore_errors=True)
        clean = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
        subprocess.run(['git', 'init', '-q', scratch], env=clean, check=True, capture_output=True)
        config = os.path.join(scratch, '.git', 'config')
        with open(config, 'rb') as f:
            before = f.read()
        env = dict(clean, GIT_DIR=os.path.join(scratch, '.git'), GIT_WORK_TREE=scratch)
        for t in TESTS:
            with self.subTest(test=t):
                r = subprocess.run([sys.executable, os.path.join(ROOT, t)], cwd=ROOT, env=env, capture_output=True, text=True)
                self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
                with open(config, 'rb') as f:
                    self.assertEqual(f.read(), before, 'the config of the repository GIT_DIR names changed')
                head = subprocess.run(['git', 'rev-parse', '-q', '--verify', 'HEAD'], cwd=scratch, env=clean, capture_output=True, text=True)
                self.assertNotEqual(head.returncode, 0, 'a commit landed in the repository GIT_DIR names: ' + head.stdout)


if __name__ == '__main__':
    unittest.main()
