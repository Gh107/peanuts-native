# SPDX-License-Identifier: GPL-3.0-only
"""Declarative kit controls pure-Java model (KitControlsModel) on the JVM."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/controls/KitControlsModel.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/controls/KitControlsJvmTest.java'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class KitControlsJvm(unittest.TestCase):
    def test_model(self):
        with tempfile.TemporaryDirectory() as d:
            classes = Path(d) / 'classes'
            r = subprocess.run(
                ['javac', '-Xlint:all,-try', '-Werror', '-d', str(classes), str(SRC), str(TEST)],
                capture_output=True,
                text=True,
                encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(
                ['java', '-cp', str(classes), 'dev.peanuts.controls.KitControlsJvmTest'],
                capture_output=True,
                text=True,
                encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertTrue(r.stdout.startswith('ok '), r.stdout)


if __name__ == '__main__':
    unittest.main()
