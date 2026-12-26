# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Dual-screen mode state machine (DualScreenMode.java with DualScreenModeJvmTest) and LIVE_CROP wiring.
The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
COMPANION = REPO / 'app/src/main/java/dev/peanuts/companion'
APP = REPO / 'app/src/main/java/dev/peanuts/app'
UI = REPO / 'app/src/main/java/dev/peanuts/ui'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/companion/DualScreenModeJvmTest.java'


def read(path):
    return path.read_text(encoding='utf-8')


def body(src, start, end):
    i = src.index(start)
    return src[i:src.index(end, i)]


class Wiring(unittest.TestCase):
    def test_controller_mode_name_and_screen_shown(self):
        ctrl = read(COMPANION / 'CompanionDisplayController.java')
        set_avail = body(ctrl, 'public void setLiveCropAvailable(boolean available)', '\n    }')
        for snippet in (
            'liveCropAvailable = available;',
            'if (!available && mode == DualScreenMode.LIVE_CROP)',
            'mode = DualScreenMode.APPS;',
            'if (canToggle()) tell(game, "none");',
        ):
            self.assertIn(snippet, set_avail, snippet)

        mode_name = body(ctrl, 'public String screenModeName()', '\n    }')
        for snippet in (
            'if (!canToggle()) return null;',
            'switch (mode.effective(liveCropAvailable))',
            'case LIVE_CROP: return "live_crop";',
            'case APPS: return "apps";',
            'default: return "companion";',
        ):
            self.assertIn(snippet, mode_name, snippet)

        shown = body(ctrl, 'Boolean screenShown()', '\n    }')
        for snippet in (
            'if (!canToggle()) return null;',
            'if (liveCropAvailable && mode == DualScreenMode.LIVE_CROP) return true;',
            'return !hidden && screenIsUp();',
        ):
            self.assertIn(snippet, shown, snippet)

        toggle = body(ctrl, 'public Boolean toggleScreen()', '/** Starts the game hold')
        self.assertIn('if (liveCropAvailable) {', toggle)
        self.assertIn('prev.next(true, true)', toggle)
        self.assertIn('return setMode(next);', toggle)

    def test_companion_exposes_current_mode(self):
        comp = read(COMPANION / 'Companion.java')
        self.assertIn('public static DualScreenMode currentMode(Activity game)', comp)
        fn = body(comp, 'public static DualScreenMode currentMode(Activity game)', '\n    }')
        self.assertIn('controller != null && controller.owns(game) ? controller.currentMode() : null', fn)

    def test_game_activity_four_finger_tap_handles_live_crop(self):
        game = read(APP / 'GameActivity.java')
        tap = body(game, 'private void fourFingerTap()', '\n    }')
        for snippet in (
            'Companion.toggleScreen(this)',
            'Companion.currentMode(this)',
            'DualScreenMode.LIVE_CROP',
            '"Second screen: live crop. Four-finger tap to hide it."',
            '"Second screen back. Four-finger tap to hide it."',
            '"Second screen hidden. Four-finger tap to show it."',
        ):
            self.assertIn(snippet, tap, snippet)

    def test_bottom_screen_treats_live_crop_as_covered(self):
        bottom = read(UI / 'BottomScreen.java')
        handoff = body(bottom, 'private static void handOff()', '\n    }')
        self.assertIn('"live_crop".equals(l.said)', handoff)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class DualScreenModeJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='dual_screen_mode_') as tmp:
            srcs = [COMPANION / 'DualScreenMode.java', TEST]
            r = subprocess.run(
                ['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', tmp, *map(str, srcs)],
                capture_output=True, text=True,
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(
                ['java', '-Dstdout.encoding=UTF-8', '-cp', tmp, 'dev.peanuts.companion.DualScreenModeJvmTest'],
                capture_output=True, text=True, encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
