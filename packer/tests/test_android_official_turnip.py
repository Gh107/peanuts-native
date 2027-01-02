# SPDX-License-Identifier: GPL-3.0-only
"""Official Peanuts Turnip pure-Java core (manifest, selector, state) on the JVM against the T14 fixture."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/app'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/OfficialTurnipJvmTest.java'
FIXTURE = REPO / 'app/src/jvmtest/resources/official-turnip/t14'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class OfficialTurnipJvm(unittest.TestCase):
    def test_core(self):
        with tempfile.TemporaryDirectory() as d:
            classes = Path(d) / 'classes'
            sources = [
                str(SRC / 'Json.java'),
                str(SRC / 'OfficialTurnipManifest.java'),
                str(SRC / 'OfficialTurnipSelect.java'),
                str(SRC / 'OfficialTurnipState.java'),
                str(TEST),
            ]
            r = subprocess.run(
                ['javac', '-Xlint:all,-try', '-Werror', '-d', str(classes), *sources],
                capture_output=True,
                text=True,
                encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(
                ['java', '-cp', str(classes), 'dev.peanuts.app.OfficialTurnipJvmTest', str(FIXTURE)],
                capture_output=True,
                text=True,
                encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertTrue(r.stdout.startswith('ok '), r.stdout)

    def test_ot06_wiring(self):
        app_src = REPO / 'app/src/main/java/dev/peanuts'
        da = (app_src / 'ui/DriverActivity.java').read_text(encoding='utf-8')
        dp = (app_src / 'ui/DriverPort.java').read_text(encoding='utf-8')
        store = (app_src / 'app/OfficialTurnipStore.java').read_text(encoding='utf-8')
        self.assertIn('Hud.drawPeanutIcon(canvas, 0xFFFFFFFF,', da)
        self.assertIn('"Peanuts Turnip"', da)
        self.assertIn('"Official"', da)
        self.assertIn('by davdxpx', da)
        self.assertIn('Roll back to ', da)
        self.assertIn('re-prepares shader caches across all games', da)
        self.assertIn('"Update now"', da)
        self.assertIn('"Later"', da)
        self.assertIn('"Skip " + updateLabel', da)
        self.assertIn('DriverPort.dismissOfficialUpdate(this, s.updateTag)', da)
        self.assertIn('DriverPort.officialMaintenance(app)', da)
        self.assertIn('DriverPort.officialChoice().equals(chosen)', da)
        self.assertIn('OfficialTurnipStore.reconcilePending(c)', dp)
        self.assertIn('OfficialTurnipStore.gcOldDirs(c)', dp)
        self.assertIn('Prefs.dismissOfficialTurnipTag(c, tag)', store)
        rec = (app_src / 'app/Recommend.java').read_text(encoding='utf-8')
        self.assertIn('OFFICIAL_TURNIP = ":official-turnip";', rec)


if __name__ == '__main__':
    unittest.main()
