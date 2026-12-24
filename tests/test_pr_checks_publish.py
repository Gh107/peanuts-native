"""pr_checks.sh's publishing-rules step: an AI trailer or new private data fails a pull request, a line its file already had does not."""
import os
import shutil
import subprocess
import tempfile
import unittest

MAIL = '@' + 'gmail.com'   # built here, so this file itself carries no address check-publish.sh would flag
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCRIPTS = ('pr_checks.sh', 'check-publish.sh')
# Every git and sh call here gets this environment: no GIT_* variable, so an inherited GIT_DIR or GIT_WORK_TREE (a hook, a tool) cannot point
# it at the real repository, and the test identity per call instead of `git config`, which would land in that repository's config.
GIT_ENV = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
GIT_ENV.update(GIT_AUTHOR_NAME='Tester', GIT_AUTHOR_EMAIL='tester@example.org', GIT_COMMITTER_NAME='Tester', GIT_COMMITTER_EMAIL='tester@example.org')


@unittest.skipUnless(shutil.which('git') and shutil.which('sh'), 'needs git and sh')
class PublishStep(unittest.TestCase):
    def setUp(self):
        self.repo = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.repo, ignore_errors=True)
        self.git('init', '-q')
        os.makedirs(os.path.join(self.repo, 'scripts'))
        for s in SCRIPTS:
            shutil.copy(os.path.join(ROOT, 'scripts', s), os.path.join(self.repo, 'scripts', s))
        self.write('sample.py', "EMAIL = 'someone" + MAIL + "'\n")
        self.git('add', '-A')
        self.git('commit', '-q', '-m', 'base')
        self.git('branch', 'base')

    def git(self, *a):
        return subprocess.run(['git', *a], cwd=self.repo, env=GIT_ENV, check=True, capture_output=True, text=True).stdout.strip()

    def write(self, name, text, mode='w'):
        with open(os.path.join(self.repo, name), mode, encoding='utf-8', newline='\n') as f:
            f.write(text)

    def change(self, name, text, message='change', mode='a'):
        self.write(name, text, mode)
        self.git('add', '-A')
        self.git('commit', '-q', '-m', message)
        r = subprocess.run(['sh', 'scripts/pr_checks.sh', 'base'], cwd=self.repo, env=GIT_ENV, capture_output=True, text=True)
        return [line for line in r.stdout.splitlines() if 'publishing rules' in line]

    def test_line_the_file_already_had(self):
        lines = self.change('sample.py', 'NAME = 1\n')
        self.assertEqual(len(lines), 1, lines)
        self.assertTrue(lines[0].startswith('base  '), lines)

    def test_new_private_data(self):
        lines = self.change('notes.md', 'write to me' + MAIL + '\n', mode='w')
        self.assertTrue(lines and lines[0].startswith('NEW   '), lines)

    def test_ai_trailer(self):
        lines = self.change('notes.md', 'a note\n', 'notes\n\nCo-Authored-By: Claude <noreply@anthropic.com>', mode='w')
        self.assertTrue(lines and lines[0].startswith('NEW   '), lines)

    def test_clean(self):
        lines = self.change('notes.md', 'a note\n', mode='w')
        self.assertTrue(lines and lines[0].startswith('ok    '), lines)

    def test_nothing_to_compare_is_no_pass(self):   # a run by hand on a branch its base already has
        r = subprocess.run(['sh', 'scripts/pr_checks.sh', 'base'], cwd=self.repo, env=GIT_ENV, capture_output=True, text=True)
        self.assertEqual(r.returncode, 2)
        self.assertIn('nothing to compare', r.stdout)


if __name__ == '__main__':
    unittest.main()
