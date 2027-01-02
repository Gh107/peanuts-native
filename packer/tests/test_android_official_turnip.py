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


if __name__ == '__main__':
    unittest.main()
