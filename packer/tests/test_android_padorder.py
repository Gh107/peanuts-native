"""Which gamepad is player 1 on Android (PadOrder.java with app/src/jvmtest's PadOrderJvmTest; issues #42, #62): an external controller before a phone's own
gamepad-like device, which gets a player only from its input; the in-game panel's Player 1 choice. The host's side, pn_hz_slot_first, is checked in engine/host/tests/t_hid.c.
The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/app/PadOrder.java'
KIND = REPO / 'app/src/main/java/dev/peanuts/controllers/PadKind.java'   # PadKind.aynOwn: the Thor's own controls by name
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/PadOrderJvmTest.java'
ACTIVITY = REPO / 'app/src/main/java/dev/peanuts/app/GameActivity.java'


class Wiring(unittest.TestCase):
    def test_activity_uses_it(self):
        t = ACTIVITY.read_text()
        self.assertIn('order.start(now)', t)
        self.assertIn('order.plays(e.getDeviceId())', t)   # keys and axes of a device without a player wait for PadOrder.active
        self.assertNotIn('Native.deviceAdded(id, d.getName(), false)', t)   # every device goes through PadOrder

    def test_bindings(self):
        self.assertIn('Java_dev_peanuts_app_Native_deviceFirst', (REPO / 'app/src/main/cpp/nxlaunch.c').read_text())
        self.assertIn('NXHOST_API int nxhost_input_device_first(int device, const char *name);', (REPO / 'engine/host/android/input_android.h').read_text())


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class PadOrderJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC), str(KIND), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.PadOrderJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
