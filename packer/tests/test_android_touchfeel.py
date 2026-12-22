"""The on-screen controls' feel across the launcher and the host (the rules themselves: engine/host/tests/t_android_input.c, t_feel): TouchControls sends each touch's
contact size and the feel from the touch_controls store; nxlaunch.c binds both weakly, so an older host takes the touch without a size and keeps its own feel."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
JAVA = REPO / 'app/src/main/java/dev/peanuts/app'


class Wiring(unittest.TestCase):
    def test_launcher_sends_size_and_feel(self):
        t = (JAVA / 'TouchControls.java').read_text(encoding='utf-8')
        self.assertIn('Native.touch2(', t)
        self.assertNotIn('Native.touch(', t)
        self.assertEqual(t.count('e.getTouchMajor(i)'), 3)   # down, move, up
        self.assertIn('Native.touchTune(t.getInt("pair", 50), t.getInt("diagonal", 80), t.getBoolean("dpad_slide", true), t.getInt("method", 0), t.getInt("contact", 100))', t)
        self.assertEqual(t.count('Native.touchInvert(invert);'), 2)   # with each layout, and when the page changed it
        n = (JAVA / 'Native.java').read_text(encoding='utf-8')
        self.assertIn('static native void touch2(int action, int pointer, float x, float y, float size);', n)
        self.assertIn('static native void touchTune(int pair, int diagonal, boolean dpadSlide, int method, int contact);', n)
        self.assertIn('static native void touchInvert(int bits);', n)

    def test_older_host_fallback(self):
        c = (REPO / 'app/src/main/cpp/nxlaunch.c').read_text(encoding='utf-8')
        for f in ('nxhost_input_touch2', 'nxhost_touch_tune', 'nxhost_touch_invert'):
            self.assertRegex(c, r'#pragma weak %s\n' % f)
        touch2, tune = (re.search(r'Native_%s\(.*?\n\}' % f, c, re.S) for f in ('touch2', 'touchTune'))
        assert touch2 and tune
        self.assertIn('if (nxhost_input_touch2) nxhost_input_touch2(action, pointer, x, y, size);', touch2.group(0))
        self.assertIn('else if (nxhost_input_touch) nxhost_input_touch(action, pointer, x, y);', touch2.group(0))
        self.assertIn('if (nxhost_touch_tune) nxhost_touch_tune(', tune.group(0))
        self.assertIn('if (nxhost_touch_invert) nxhost_touch_invert(bits);', c)

    def test_host_exports_them(self):
        h = (REPO / 'engine/host/android/input_android.h').read_text(encoding='utf-8')
        self.assertIn('NXHOST_API void nxhost_input_touch2(int action, int id, float x, float y, float size);', h)
        self.assertIn('NXHOST_API void nxhost_touch_tune(int pair, int diagonal, bool dpad_slide, int method, int contact);', h)
        self.assertIn('NXHOST_API void nxhost_touch_invert(int invert_right);', h)


if __name__ == '__main__':
    unittest.main()
