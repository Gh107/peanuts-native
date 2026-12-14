"""PEANUTS: the run log's version lines (android/app/src/main/java/dev/peanuts/app/RunVersions.java, noted by GameActivity.versionNotes): the game file's
versions and the one the pack runs, the pack's version / main build / the app that made it, and each DLC's title ID, version, name and whether the game got it.
The JVM part (RunVersionsJvmTest) is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SRC = REPO / 'android/app/src/main/java/dev/peanuts/app'
TEST = REPO / 'android/app/src/jvmtest/java/dev/peanuts/app/RunVersionsJvmTest.java'


class Wiring(unittest.TestCase):
    def test_noted_at_start(self):
        ga = (SRC / 'GameActivity.java').read_text(encoding='utf-8')
        self.assertRegex(ga, r'for \(String n : versionNotes\(game, pack, id\)\) Native\.note\(n\);')
        self.assertIn('aocMap = links;', ga)
        for call in ('RunVersions.game(', 'RunVersions.pack(', 'RunVersions.dlc('):
            self.assertIn(call, ga)

    def test_build_log_probes_inputs(self):
        bs = (REPO / 'android/app/src/main/java/dev/peanuts/build/BuildService.java').read_text(encoding='utf-8')
        self.assertTrue(re.search(r'log\("update: " \+ fileLine\(r\.update\) \+ holdsLine\(r\.update\)\)', bs))
        self.assertIn('for (File d : r.dlcs) log("dlc: " + fileLine(d) + holdsLine(d));', bs)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_lines(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC / 'RunVersions.java'), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.RunVersionsJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertTrue(r.stdout.startswith('ok '), r.stdout)


if __name__ == '__main__':
    unittest.main()
