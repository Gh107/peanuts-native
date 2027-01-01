"""The Players window (a game's controller applet, dev.peanuts.controllers.JoinScreen through dev.peanuts.app.CtrlScreen): its state and words
(JoinState), the controller kinds and their pictures (PadKind, res drawable pad_*), the UI text rules, and that nothing in it takes the keys' focus (the
host takes every controller key while it shows). The JVM part is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src'
CTL = APP / 'main/java/dev/peanuts/controllers'
STATE, KIND, SCREEN, SETUP, STEPS = CTL / 'JoinState.java', CTL / 'PadKind.java', CTL / 'JoinScreen.java', CTL / 'PadSetup.java', CTL / 'SetupSteps.java'
CTRL = APP / 'main/java/dev/peanuts/app/CtrlScreen.java'
TEST = APP / 'jvmtest/java/dev/peanuts/controllers/ControllersJvmTest.java'
DRAW = APP / 'main/res/drawable'


class Source(unittest.TestCase):
    def test_every_kind_has_a_picture(self):
        arts = re.findall(r'[A-Z_0-9]+\("([a-z_0-9]+)"\)', KIND.read_text(encoding='utf-8'))
        self.assertGreaterEqual(len(arts), 13)
        for a in arts + ['key_l', 'key_r']:
            f = DRAW / f'pad_{a}.xml'
            self.assertTrue(f.exists(), f.name)
            self.assertNotIn(b'\r', f.read_bytes(), f'{f.name}: LF only')
            self.assertIn('android:viewportWidth="64"', f.read_text(encoding='utf-8'), f.name)

    def test_nothing_takes_the_focus(self):
        src = SCREEN.read_text(encoding='utf-8')
        self.assertIn('b.setFocusable(false);', src, 'the pill buttons are for touch')
        self.assertIn('card.setFocusable(false);', src)
        self.assertNotIn('requestFocus', src)
        self.assertIn('setClickable(true);   // touches stop here', src)

    def test_ctrl_screen_feeds_it(self):
        src = CTRL.read_text(encoding='utf-8')
        self.assertIn('new dev.peanuts.controllers.JoinScreen(', src)
        self.assertIn('Native.ctrlButton(0)', src)
        self.assertIn('Native.ctrlButton(1)', src)
        self.assertIn('Native.ctrlButton(2)', src)
        self.assertIn('UI.postDelayed(this, 100)', src)
        self.assertIn('indexOfChild(a.panelView())', src, 'under the in-game panel, so Stop stays reachable')

    def test_smart_players(self):
        """TV or hands (PadOrder.tv through GameActivity), player 1 just used stays (pn_hz_join_keep), touch over a taken-over controller, repeats dropped"""
        act = (APP / 'main/java/dev/peanuts/app/GameActivity.java').read_text(encoding='utf-8')
        self.assertIn('order.tv(onTv())', act)
        self.assertIn('rotationWatch.displaysChanged = ', act, 'docking or a TV connected while the game runs')
        self.assertIn('public void release(int id) { Native.deviceRemoved(id);', act)
        self.assertIn('(CtrlScreen.key(e) || Native.key(', act, 'the window sees the key before the host')
        ctrl = CTRL.read_text(encoding='utf-8')
        self.assertIn('if (e.getRepeatCount() > 0) return true;', ctrl, "a held key's repeats never reach the window")
        self.assertIn('String end = on ? null : state();', ctrl, 'how a window ended is read when it closes, before the next one can open')
        self.assertIn('JoinState.ended(state)', ctrl)
        self.assertIn('screen.touchPlays(end[2] == 1)', ctrl)
        self.assertIn('join.again(', ctrl)
        host = (REPO / 'crates/rt-horizon/src/host_os/launcher/join.rs').read_text(encoding='utf-8')
        self.assertIn('pn_hz_join_keep(join, ', host)
        self.assertIn('(join.min, join.max) == (min, max)', host, 'asked again: the same request only')
        self.assertIn('if holds[0].is_null() && input.touches.controls.enabled {', host, 'the on-screen controls taken over only while shown')
        self.assertIn('pn_hz_join_first(join, ON_SCREEN)', host)
        self.assertIn('pn_hz_join_first_free(join, ON_SCREEN)', host)
    def test_page_is_wired(self):
        man = (APP / 'main/AndroidManifest.xml').read_text(encoding='utf-8')
        self.assertIn('android:name="dev.peanuts.controllers.ControllersActivity"', man)
        game = (APP / 'main/java/dev/peanuts/app/GameActivity.java').read_text(encoding='utf-8')
        self.assertIn('padSetup(GameActivity.this, p.id, titleId()); int pl = Native.deviceAdded(', game, 'the setup reaches the host before the controller takes a player')
        self.assertIn('for (int id : pads) ControllersBridge.padSetup(this, id, titleId());', game, 'a change on the page reaches a running game when it is back')
        bridge = (APP / 'main/java/dev/peanuts/app/ControllersBridge.java').read_text(encoding='utf-8')
        self.assertIn('leftDz = PadSetup.deadZone(Prefs.stickDeadZone(c, titleId, false), right ? s.dzRight : s.dzLeft)', bridge)
        self.assertIn('rightDz = PadSetup.deadZone(Prefs.stickDeadZone(c, titleId, true), s.dzRight)', bridge)
        self.assertIn('Native.deviceSetup(id, joy != null ? "" : s.map, leftDz, rightDz, right ? s.rangeRight : s.rangeLeft, s.rangeRight, s.invert())', bridge)
        self.assertIn('PadSetup.RUMBLE[', (APP / 'main/java/dev/peanuts/app/Rumble.java').read_text(encoding='utf-8'))
        self.assertIn('"Controllers", true, () -> {', (APP / 'main/java/dev/peanuts/app/InGamePanel.java').read_text(encoding='utf-8'))
        self.assertIn('dev.peanuts.controllers.ControllersActivity.open(a, ', (APP / 'main/java/dev/peanuts/app/InGamePanel.java').read_text(encoding='utf-8'))
        page = (CTL / 'ControllersActivity.java').read_text(encoding='utf-8')
        self.assertIn('b.setFocusable(false); row.addView(b, spaced(row));', page, "the set-up's buttons are for touch: every controller press is an answer")
        self.assertIn('SETTLE_MS = 700', page, 'one press never fills two steps')

    def test_texts(self):
        for f in (STATE, SCREEN, SETUP, STEPS, CTL / 'ControllersActivity.java', CTL / 'PadView.java'):
            for s in re.findall(r'"((?:[^"\\]|\\.)*)"', f.read_text(encoding='utf-8')):
                for bad in ('\u2014', '\u2013', '\u00b7', ' \u2022 ', '...', '\u2026', '!'):
                    self.assertNotIn(bad, s, f'{f.name}: "{s}" (UI-RULES.md)')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_state_and_kinds(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(STATE), str(KIND), str(SETUP), str(STEPS), str(CTL / 'RumbleEnvelope.java'), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.controllers.ControllersJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
