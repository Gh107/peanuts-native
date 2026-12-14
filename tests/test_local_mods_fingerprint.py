"""Peanuts Local: the mods value, DM_COOP_MODS (dev.peanuts.local.ModsFingerprint, CONTRACT C6). ModsFingerprintJvmTest builds mods (RomFS, add-on
content, a code mod), a cheats folder and a variant in a temporary folder and checks the canonical form against vectors an independent implementation
computed: the overlay's first-wins rule, a code mod only with its build, the cheats that run (masters, enabled keys without case, labels left out),
DM_PATCH_VARIANT, the same value for a renamed mod folder, another value for another priority, and the hash cache. The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'android/app/src'
SRCS = [APP / 'main/java/dev/peanuts/local/ModsFingerprint.java', APP / 'main/java/dev/peanuts/mods/ModStore.java',
        APP / 'jvmtest/java/dev/peanuts/local/ModsFingerprintJvmTest.java']


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_mods_fingerprint(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', str(d)] + [str(s) for s in SRCS], check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', str(d), 'dev.peanuts.local.ModsFingerprintJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
