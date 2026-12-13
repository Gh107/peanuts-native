"""protected-files.yml: a pull request that changes a file .github/CODEOWNERS protects fails and is closed, unless its author is listed for that file."""
import os
import shutil
import subprocess
import tempfile
import textwrap
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
with open(os.path.join(ROOT, '.github', 'workflows', 'protected-files.yml'), encoding='utf-8') as f:
    YML = f.read()
with open(os.path.join(ROOT, '.github', 'CODEOWNERS'), encoding='utf-8') as f:
    OWNERS = f.read()
SCRIPT = textwrap.dedent(YML.split('        run: |\n', 1)[1])
LIST = '# a comment @carol\n\n/docs/ @alice @Bob\n/docs/open.md @alice @bob @carol\n/one.txt @alice\n'
BASH = shutil.which('bash')   # the full path: Windows would start WSL's bash for the bare name
GH = '''#!/bin/sh
case "$*" in
  *contents/.github/CODEOWNERS*ref=base) [ -n "$LIST_ERROR" ] && { echo "gh: $LIST_ERROR" >&2; exit 1; }; cat list ;;
  *pulls/7/files*) cat names ;;
  *) echo "$*" >> calls ;;
esac
'''


@unittest.skipUnless(BASH, 'needs bash')
class ProtectedFiles(unittest.TestCase):
    def guard(self, author, names, event='pull_request_target', files=None, rules=LIST, error=''):
        d = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, d, ignore_errors=True)
        for name, text in (('gh', GH), ('names', ''.join(n + '\n' for n in names)), ('calls', ''), ('list', rules), ('guard.sh', SCRIPT)):
            with open(os.path.join(d, name), 'w', encoding='utf-8', newline='\n') as f:
                f.write(text)
        os.chmod(os.path.join(d, 'gh'), 0o755)
        env = dict(os.environ, AUTHOR=author, FILES=str(len(names) if files is None else files), EVENT=event, REPO='o/r', PR='7', BASE='base', GH_TOKEN='x',
                   LIST_ERROR=error)
        r = subprocess.run([BASH, '-c', 'export PATH="$PWD:$PATH"; . ./guard.sh'], cwd=d, env=env, capture_output=True, text=True)
        with open(os.path.join(d, 'calls'), encoding='utf-8') as f:
            return r.returncode, f.read()

    def test_listed(self):
        self.assertEqual(self.guard('alice', ['docs/a.md', 'one.txt']), (0, ''))
        self.assertEqual(self.guard('bob', ['docs/sub/a.md']), (0, ''), 'a login in any case')

    def test_not_listed(self):
        for names in (['one.txt'], ['x', 'ONE.TXT'], ['docs/a.md'], ['Docs/sub/b c.md']):
            code, calls = self.guard('carol', names)
            self.assertEqual(code, 1, names)
            self.assertTrue(calls.startswith('pr close 7 --repo o/r'), (names, calls))
        self.assertIn('(docs/ one.txt)', self.guard('carol', ['one.txt', 'docs/a', 'docs/b'])[1], "the list's paths are named, not the pull request's")

    def test_each_path_has_its_own_accounts(self):
        self.assertEqual(self.guard('bob', ['one.txt'])[0], 1)
        self.assertEqual(self.guard('carol', ['docs/open.md']), (0, ''), 'the later line counts')

    def test_other_files(self):
        self.assertEqual(self.guard('carol', ['docs.md', 'adocs/x', 'x/one.txt', 'one.txt.bak', 'docs']), (0, ''))

    def test_lookalike_login(self):
        for who in ('alice2', 'xalice', 'ali', 'alice-bot', ''):
            self.assertEqual(self.guard(who, ['one.txt'])[0], 1, who)

    def test_fork_token_cannot_close(self):
        self.assertEqual(self.guard('carol', ['one.txt'], event='pull_request'), (1, ''))

    def test_list_missing_empty_or_unreadable(self):
        self.assertEqual(self.guard('carol', ['one.txt'], error='Not Found (HTTP 404)'), (0, ''), 'a base branch without a list protects nothing')
        self.assertEqual(self.guard('carol', ['one.txt'], rules=''), (0, ''))
        self.assertEqual(self.guard('carol', ['x'], error='Server Error (HTTP 502)'), (1, ''), 'an error is never a pass')

    def test_too_many_files(self):
        self.assertEqual(self.guard('carol', ['x'], files=3001), (1, ''))

    def test_this_repository(self):
        names = ['kits/signing-key.pub', '.github/CODEOWNERS', '.github/workflows/protected-files.yml']
        for name in names:
            self.assertEqual(self.guard('someone', [name], rules=OWNERS)[0], 1, name)
        for who in ('igawa6', 'davdxpx'):
            self.assertEqual(self.guard(who, names, rules=OWNERS), (0, ''), who)

    def test_every_line_is_one_the_check_reads(self):
        for row in OWNERS.splitlines():
            if row and not row.startswith('#'):
                self.assertRegex(row, r'^/[A-Za-z0-9._/-]+( @[A-Za-z0-9-]+)+$', 'a path from the root without wildcards, then accounts')
                path = row.split(' ')[0]
                self.assertTrue(os.path.exists(os.path.join(ROOT, path[1:])), path + ' is not in the repository')
                self.assertEqual(path.endswith('/'), os.path.isdir(os.path.join(ROOT, path[1:])), path + ': a folder ends with /')

    def test_nothing_of_the_pull_request_runs(self):
        self.assertNotIn('uses:', YML, 'no checkout: pull_request_target has a token that may write')
        self.assertNotIn('${{', SCRIPT, 'values reach the script as environment variables only')
        self.assertNotIn('pull_request.head', YML)
        self.assertIn('permissions: {}', YML)


if __name__ == '__main__':
    unittest.main()
