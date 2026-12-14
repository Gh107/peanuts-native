"""Peanuts Local: which games get "Play together" (dev.peanuts.local.LdnGames): main imports nn::ldn, read from the pack's main.patched.bin; the
profile's game.tsv local_play row (build.gradle localPlayOf, Profile.localPlay) leaves out a game that imports it without local play ("0"), marks a game
tested and gives its words. LdnGamesJvmTest builds small module images and reads them; this runner reads the same files with the repository's own reader
(packer/nso_syms.py dynsyms) and checks both agree. The JVM part is skipped without a JDK."""
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src'
CODE = APP / 'main/java/dev/peanuts/local/LdnGames.java'
TEST = APP / 'jvmtest/java/dev/peanuts/local/LdnGamesJvmTest.java'
sys.path.insert(0, str(REPO / 'packer'))
import nso_syms  # noqa: E402


class Tables(unittest.TestCase):
    def test_no_title_ids_in_the_code(self):
        # per-game facts are profile keys (games/<id>/game.tsv local_play), not title IDs in the app's code
        self.assertEqual(re.findall(r'"[0-9A-Fa-f]{16}"', CODE.read_text(encoding='utf-8')), [])

    def test_profile_column(self):
        gradle = (REPO / 'app/build.gradle').read_text(encoding='utf-8')
        self.assertIn("def localPlayOf = { String game -> tsvRows(game, 'local_play')", gradle)
        self.assertIn("optionGroupsOf(g), localPlayOf(g), androidThreadTuningOf(g), opModeOf(g), codeOf(g), ueMallocOf(g), ", gradle)   # PEANUTS: #969 appends android_thread_tuning (column 46); C4 op_mode and code (47, 48); ue_malloc (49); columns 50-53 follow, then fps_lock (54) and drs_floor (55)
        profile = (APP / 'main/java/dev/peanuts/app/Profile.java').read_text(encoding='utf-8')
        self.assertIn('p.optionGroups = parseOptionGroups(c.length > 44 ? c[44] : "");', profile)
        self.assertIn('p.localPlay = c.length > 45 ? c[45] : "";', profile)
        nx = (APP / 'main/java/dev/peanuts/app/NxApp.java').read_text(encoding='utf-8')
        self.assertIn('p.localPlay', nx)
        self.assertIn('appProfileLookup', CODE.read_text(encoding='utf-8'))

    def test_game_tsv_rows_match_the_jvm_table(self):
        src = TEST.read_text(encoding='utf-8')
        table = dict(re.findall(r'"([0-9A-F]{16})", "([^"]*)"', src[src.index('PROFILES = '):src.index('public static void main')]))
        self.assertEqual(set(table), {'0100152000022000', '0100F7E00C70E000'})
        for tid, want in table.items():
            rows = [l.split('\t') for l in (REPO / 'games' / tid / 'game.tsv').read_text(encoding='utf-8').splitlines() if l.startswith('local_play\t')]
            self.assertEqual(len(rows), 1, tid)
            self.assertEqual(' '.join(f.strip() for f in rows[0][1:] if f.strip()), want, tid)   # as localPlayOf joins them

    def test_key_documented(self):
        self.assertIn('| `local_play` |', (REPO / 'games/README.md').read_text(encoding='utf-8'))


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_ldn_games(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            out = d / 'img'
            out.mkdir()
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', str(d), str(CODE), str(TEST)], check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', str(d), 'dev.peanuts.local.LdnGamesJvmTest', str(out)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            lines = r.stdout.split('\n')
            self.assertEqual(lines[-2] if lines[-1] == '' else lines[-1], 'ok')
            seen = 0
            for l in lines:
                if not l.startswith('img'):
                    continue
                name, java = l.split()
                syms = nso_syms.dynsyms((out / name).read_bytes())
                ldn = any(s.startswith('_ZN2nn3ldn') and not defined for s, defined, _ in syms)
                self.assertEqual(ldn, java == 'true', name)
                seen += 1
            self.assertEqual(seen, 4)


if __name__ == '__main__':
    unittest.main()
