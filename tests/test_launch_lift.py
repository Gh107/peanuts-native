"""The game start from Home's cover (dev.peanuts.ui.LaunchLift, LaunchPose, StartCover): the pose on the JVM (android/app/src/jvmtest's
LaunchPoseJvmTest; skipped without a JDK), and the wiring: Library arms the cover, Screens.startGame lifts it only for a start on Home's own display after
"Who's playing?", Motion's plain fade steps aside, the game's start screen follows the same pose, the window animations hold Home over the game for the
whole motion, and no upstream file changes."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'android/app/src'
PN = APP / 'main/java/dev/peanuts'
UI = PN / 'ui'
UP = APP / 'main/java/dev/nxnative/android'
ANIM = APP / 'peanuts/res/anim'


def read(p):
    return p.read_text(encoding='utf-8')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_pose_jvm(self):
        with tempfile.TemporaryDirectory(prefix='launchpose_') as t:
            subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', t, str(UI / 'LaunchPose.java'),
                            str(APP / 'jvmtest/java/dev/peanuts/ui/LaunchPoseJvmTest.java')], check=True)
            r = subprocess.run(['java', '-cp', t, 'dev.peanuts.ui.LaunchPoseJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout, r'^ok \d+')


class Wiring(unittest.TestCase):
    def test_pose_has_no_android(self):
        self.assertNotIn('import android', read(UI / 'LaunchPose.java'), 'the JVM runs it')

    def test_library_arms_the_cover(self):
        lib = read(UI / 'Library.java')
        play = lib[lib.index('private void play(Row r)'):]
        play = play[:play.index('\n    }\n')]
        arm = play.index('LaunchLift.arm(a, tiles.get(r.id()), r.id(), r.name());')
        self.assertLess(arm, play.index('BottomScreen.launching('), 'armed before the bottom screen asks whether it lifts')
        self.assertLess(arm, play.index('Upstream.launch(a, r.game)'))
        self.assertIn('startsPage(r)', play)

    def test_start_lifts_only_on_homes_own_display(self):
        s = read(PN / 'Screens.java')
        start = s[s.index('public static void startGame('):]
        start = start[:start.index('\n    }\n')]
        go = start.index('LaunchLift.go(launcher, intent)')
        self.assertLess(start.index('WhoPlaysActivity.ask(launcher, intent)'), go, '"Who\'s playing?" asks first: no lift')
        self.assertLess(start.index('startOn(launcher, new Intent(intent).putExtra(TV, true)'), go, 'the TV start returns before')
        self.assertLess(start.index('startOn(launcher, intent, d.getDisplayId())'), go, 'Swap screens returns before')
        self.assertLess(go, start.index('launcher.startActivity(intent);'))
        self.assertIn('LaunchLift.cancel()', start, 'a refused start takes the layer away')
        self.assertLess(start.index('launcher.startActivity(intent);'), start.index('LaunchLift.transition(launcher)'), 'the window animation follows the start')

    def test_plain_fade_steps_aside(self):
        m = read(UI / 'Motion.java')
        launched = m[m.index('static void launched(Activity a)'):]
        first = launched.split('\n')[1]
        self.assertIn('if (LaunchLift.active(a)) return;', first)

    def test_game_follows_the_same_pose(self):
        sc = read(UI / 'StartCover.java')
        self.assertIn('LaunchLift.from(act.getIntent())', sc, "the game's start screen reads where the cover came from")
        self.assertIn('LaunchPose.at(SystemClock.uptimeMillis() - l.at', sc, 'one clock in both processes')
        self.assertIn('BackgroundFlow.clock(back)', sc, 'both backgrounds drift on the clock')
        lift = read(UI / 'LaunchLift.java')
        self.assertIn('intent.putExtra(EXTRA_AT, now).putExtra(EXTRA_FROM, from).putExtra(EXTRA_SCREEN, screen);', lift)
        self.assertIn('GameReturn.processAlive(launcher, ":game", -1)', lift, 'a running game comes back without a start screen')
        self.assertIn('ValueAnimator.areAnimatorsEnabled()', lift)

    def test_bottom_screen_lands_with_the_top(self):
        bp = read(UI / 'BottomPanel.java')
        self.assertIn('long wait = LaunchLift.armed(titleId) ? Motion.FOCUS : 0;', bp)
        self.assertIn('.setStartDelay(wait).setDuration(Motion.EMPHASIS)', bp)
        self.assertIn('next == LAUNCH && Motion.fades()', bp, 'reduced motion: the start page fades in, no cut')

    def test_window_animations_hold_home(self):
        def attrs(name):
            x = read(ANIM / (name + '.xml'))
            return {k: v for k, v in re.findall(r'android:(\w+)="([^"]+)"', x)}
        for long_, short in (('peanuts_lift_out', 'peanuts_lift_stay'), ('peanuts_lift_out_short', 'peanuts_lift_stay_short')):
            out, stay = attrs(long_), attrs(short)
            self.assertEqual(out['zAdjustment'], 'top', 'Home stays over the game\'s window')
            self.assertEqual((out['fromAlpha'], out['toAlpha']), ('1', '0'))
            self.assertEqual(int(out['startOffset']) + int(out['duration']), int(stay['duration']), 'the game\'s window waits as long as Home holds and fades')
            self.assertEqual(int(out['duration']), 120, 'Motion.EXIT')
        self.assertGreaterEqual(int(attrs('peanuts_lift_out_short')['startOffset']), 510, 'the cover has grown (LaunchPose.END_MS)')
        self.assertIn('END_MS = 510', read(UI / 'LaunchPose.java'))

    def test_no_upstream_file(self):
        for f in UP.rglob('*.java'):
            self.assertNotIn('LaunchLift', read(f), f.name)


if __name__ == '__main__':
    unittest.main()
