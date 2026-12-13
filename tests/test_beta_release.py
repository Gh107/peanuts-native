"""scripts/beta-release.sh with a stand-in gh: which releases it promotes or withdraws, and when it refuses (no network, no real gh)"""
import datetime
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SCRIPT = REPO / 'scripts/beta-release.sh'

FAKE_GH = r'''#!/bin/sh
echo "gh $*" >> "$FAKE_GH/log"
case "$1 $2" in
"release view") [ -f "$FAKE_GH/view" ] || exit 1; cat "$FAKE_GH/view" ;;
"release edit") ;;
*) exit 3 ;;
esac
'''


@unittest.skipUnless(shutil.which('sh'), 'no sh')
class BetaRelease(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.bin = Path(self.tmp.name) / 'bin'
        self.bin.mkdir()
        (self.bin / 'gh').write_text(FAKE_GH, newline='\n')
        (self.bin / 'gh').chmod(0o755)
        self.gh = Path(self.tmp.name) / 'gh'
        self.gh.mkdir()

    def tearDown(self):
        self.tmp.cleanup()

    def release(self, draft=False, pre=True, hours=30.0):
        """What gh release view answers (its --jq '... | @tsv' already applied)"""
        at = '' if draft else (datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(hours=hours)).strftime('%Y-%m-%dT%H:%M:%SZ')
        (self.gh / 'view').write_text(f'{str(draft).lower()}\t{str(pre).lower()}\t{at}\n', newline='\n')

    def run_script(self, *args):
        env = dict(os.environ, PATH=str(self.bin) + os.pathsep + os.environ.get('PATH', ''), FAKE_GH=self.gh.as_posix(), PN_APP_REPO='owner/app')
        r = subprocess.run(['sh', SCRIPT.as_posix(), *args], env=env, capture_output=True, text=True)
        log = (self.gh / 'log').read_text() if (self.gh / 'log').is_file() else ''
        return r, [line for line in log.splitlines() if line.startswith('gh release edit')]

    def test_promotes_a_beta_after_a_day(self):
        self.release(hours=30)
        r, edits = self.run_script('promote', 'v0.1.12-1')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(edits, ['gh release edit v0.1.12-1 --repo owner/app --prerelease=false'])

    def test_a_beta_of_hours_waits(self):
        self.release(hours=2)
        r, edits = self.run_script('promote', 'v0.1.12-1')
        self.assertEqual(r.returncode, 1)
        self.assertIn('for 2 hours', r.stderr)
        self.assertEqual(edits, [])
        r, edits = self.run_script('promote', 'v0.1.12-1', '--now')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(edits, ['gh release edit v0.1.12-1 --repo owner/app --prerelease=false'])

    def test_a_hotfix_tag(self):
        self.release(hours=25)
        r, edits = self.run_script('promote', 'v0.1.11.1')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(edits, ['gh release edit v0.1.11.1 --repo owner/app --prerelease=false'])

    def test_nothing_to_promote(self):
        self.release(pre=False)
        r, edits = self.run_script('promote', 'v0.1.11-1')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('full release already', r.stdout)
        self.assertEqual(edits, [])
        self.release(draft=True)
        r, edits = self.run_script('promote', 'v0.1.12-1')
        self.assertEqual(r.returncode, 1)
        self.assertEqual(edits, [])

    def test_withdraw_makes_a_draft(self):
        self.release(hours=3)
        r, edits = self.run_script('withdraw', 'v0.1.12-1')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(edits, ['gh release edit v0.1.12-1 --repo owner/app --draft=true'])
        self.release(draft=True)
        r, edits = self.run_script('withdraw', 'v0.1.12-1')
        self.assertEqual((r.returncode, len(edits)), (0, 1), 'a draft is left as it is')

    def test_dry_run_edits_nothing(self):
        self.release(hours=30)
        r, edits = self.run_script('promote', 'v0.1.12-1', '--dry-run')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('would run: gh release edit v0.1.12-1 --repo owner/app --prerelease=false', r.stdout)
        self.assertEqual(edits, [])

    def test_never_the_kits_release(self):
        self.release(hours=30)
        for tag in ('kits', 'modkits', 'v0.1.12-rc1', 'v0.1.12.1.1'):
            r, _ = self.run_script('promote', tag)
            self.assertEqual(r.returncode, 1, tag)
        self.assertFalse((self.gh / 'log').exists(), 'gh is not even asked')

    def test_unknown_release_and_usage(self):
        r, edits = self.run_script('promote', 'v0.1.99-1')
        self.assertEqual(r.returncode, 1)
        self.assertIn('no release v0.1.99-1', r.stderr)
        self.assertEqual(self.run_script('publish', 'v0.1.12-1')[0].returncode, 2)
        self.assertEqual(self.run_script('promote')[0].returncode, 2)


if __name__ == '__main__':
    unittest.main()
