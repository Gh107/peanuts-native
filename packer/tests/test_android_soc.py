"""The in-game overlay's SoC temperature line (SocZones.java and SocTemp.java in app/src/main/java/dev/peanuts/overlay, with
app/src/jvmtest's SocZonesJvmTest; the hook in Overlay.java): which thermal zones count, their temps, the hottest. The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/overlay/SocZones.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/overlay/SocZonesJvmTest.java'
OVERLAY = REPO / 'app/src/main/java/dev/peanuts/app/Overlay.java'


class Wiring(unittest.TestCase):
    def test_overlay_hooks(self):
        t = OVERLAY.read_text()
        self.assertIn('{"soc", "Temperature", "temp"}', (REPO / 'app/src/main/java/dev/peanuts/overlay/HudSettings.java').read_text())
        self.assertIn('boolean soc = Prefs.overlayItem(ctx, "soc");', t)
        self.assertIn('&& !soc && ', t)
        self.assertIn('if (soc) dev.peanuts.overlay.SocTemp.append(s);', t)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class SocZonesJvm(unittest.TestCase):
    def test_zones(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.overlay.SocZonesJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
