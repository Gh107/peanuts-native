"""Low-memory RAM saver launch notice (LowRamNotice.java with LowRamNoticeJvmTest), RamSaver.java with RamSaverJvmTest,
and their wiring in MainActivity, GameActivity, Prefs, and Ctl.
The JVM parts are skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
APP = REPO / 'app/src/main/java/dev/peanuts/app'
BUILD = REPO / 'app/src/main/java/dev/peanuts/build'
CTL = REPO / 'app/src/main/java/dev/peanuts/ctl'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/LowRamNoticeJvmTest.java'
RAM_SAVER_TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/RamSaverJvmTest.java'


def read(path):
    return path.read_text(encoding='utf-8')


class Wiring(unittest.TestCase):
    def test_prefs_dismissal_and_reset(self):
        prefs = read(APP / 'Prefs.java')
        self.assertIn('static boolean ramSaverPromptDismissed(Context c, String titleId)', prefs)
        self.assertIn('static void ramSaverPromptDismissed(Context c, String titleId, boolean dismissed)', prefs)
        self.assertIn('gameKey("ram_saver_prompt_dismissed", titleId)', prefs)
        reset = prefs[prefs.index('static void resetGame('):]
        reset = reset[:reset.index('\n    }')]
        self.assertIn('e.remove(gameKey("ram_saver_prompt_dismissed", titleId));', reset)

    def test_ctl_control_play_guard(self):
        ctl = read(CTL / 'Ctl.java')
        self.assertIn('public static boolean inControlPlay() { return controlPlay; }', ctl)
        self.assertIn('watchPlay(new Pending(r, res), () -> Up.launch(a, g.raw));', ctl)
        body = ctl[ctl.index('private static void watchPlay('):]
        body = body[:body.index('\n    }')]
        on = body.index('controlPlay = true;')
        call = body.index('step.run();')
        fin = body.index('} finally {')
        off = body.index('controlPlay = false;')
        self.assertLess(on, call)
        self.assertLess(call, fin)
        self.assertLess(fin, off)

    def test_main_activity_launch_wiring(self):
        main = read(APP / 'MainActivity.java')
        # ProgramSwitchActivity handoffs bypass the prompt via the 2-arg overload
        self.assertIn('if (switched != null) { startWithDriver(switched.game, switched); return; }', main)

        # fromIntent --ez run true sets and clears intentAutoLaunch around launch(g)
        from_intent = main[main.index('    private void fromIntent(Intent i) {'):]
        from_intent = from_intent[:from_intent.index('\n    }')]
        self.assertIn('intentAutoLaunch = true;', from_intent)
        self.assertIn('intentAutoLaunch = prevAuto;', from_intent)
        self.assertLess(from_intent.index('intentAutoLaunch = true;'), from_intent.index('launch(g);'))
        self.assertLess(from_intent.index('launch(g);'), from_intent.index('intentAutoLaunch = prevAuto;'))

        # ShaderUpgradeUi exposes running() like ModShadersUi so dropped overlapping starts cannot clobber per-stage flags
        self.assertIn('public static boolean running() { return running; }', read(BUILD / 'ShaderUpgradeUi.java'))
        self.assertIn('private boolean shaderUpgradeAutomated, modShadersAutomated;', main)

        # launch records shaderUpgradeAutomated unless ShaderUpgradeUi is already running
        launch = main[main.index('    public void launch(Game card) {'):]
        launch = launch[:launch.index('\n    }')]
        self.assertIn('dev.peanuts.ctl.Ctl.inControlPlay() || intentAutoLaunch', launch)
        self.assertIn('if (!dev.peanuts.build.ShaderUpgradeUi.running()) shaderUpgradeAutomated = automated;', launch)

        # launchModShaders consumes shaderUpgradeAutomated and hands off to modShadersAutomated unless ModShadersUi is already running
        mod_shaders = main[main.index('    private void launchModShaders('):]
        mod_shaders = mod_shaders[:mod_shaders.index('\n    }')]
        self.assertIn('boolean automated = shaderUpgradeAutomated;', mod_shaders)
        self.assertIn('shaderUpgradeAutomated = false;', mod_shaders)
        self.assertIn('if (!dev.peanuts.build.ModShadersUi.running()) modShadersAutomated = automated;', mod_shaders)

        # launchShaders consumes modShadersAutomated and routes synchronous starts through startMaybeAutomated,
        # while the interactive "Start anyway" dialog button still calls start(g) directly
        shaders = main[main.index('    private void launchShaders('):]
        shaders = shaders[:shaders.index('\n    }')]
        self.assertIn('boolean automated = modShadersAutomated;', shaders)
        self.assertIn('modShadersAutomated = false;', shaders)
        self.assertEqual(shaders.count('startMaybeAutomated(g, automated);'), 3)
        self.assertIn('setPositiveButton("Start anyway", (d, w) -> start(g))', shaders)

        # startMaybeAutomated sets and restores lowRamBypass around start(g)
        maybe = main[main.index('    private void startMaybeAutomated('):]
        maybe = maybe[:maybe.index('\n    }')]
        self.assertIn('lowRamBypass = automated;', maybe)
        self.assertIn('try { start(g); } finally { lowRamBypass = prev; }', maybe)

        # 1-arg startWithDriver routes all 3 continuations of start(Game g) into checkLowRamAndStart
        one_arg = main[main.index('    private void startWithDriver(Game g) {'):]
        one_arg = one_arg[:one_arg.index('\n    }')]
        self.assertIn('checkLowRamAndStart(g);', one_arg)

        # checkLowRamAndStart gates on lowRamBypass / Ctl.inControlPlay, prefs, meminfo -> ActivityManager fallback,
        # env.txt / Prefs.gameEnv / env-<titleId>.txt overrides, and refreshes open GameSettings when enabling RAM saver
        helper = main[main.index('    private void checkLowRamAndStart(Game g) {'):]
        helper = helper[:helper.index('\n    }')]
        for snippet in (
            'lowRamBypass || dev.peanuts.ctl.Ctl.inControlPlay()',
            'Prefs.ramSaver(this, g.titleId)',
            'Prefs.ramSaverPromptDismissed(this, g.titleId)',
            'dev.peanuts.build.BuildMemory.readMeminfo()',
            'LowRamNotice.availableMb(meminfo, 0L)',
            'ActivityManager.MemoryInfo',
            '"env.txt"',
            '"env-" + g.titleId + ".txt"',
            'Prefs.gameEnv(this, g.titleId)',
            'LowRamNotice.shouldOffer(',
            'setTitle(LowRamNotice.TITLE)',
            'LowRamNotice.message(g.name, availMb)',
            '"Turn on RAM saver"',
            'Prefs.ramSaver(this, g.titleId, true);',
            'gameSettingsAgainFor(g.titleId);',
            '"Play without it"',
            'Prefs.ramSaverPromptDismissed(this, g.titleId, true);',
            'setNegativeButton("Cancel", null).show();',
            'startWithDriver(g, null);',
        ):
            self.assertIn(snippet, helper, snippet)

    def test_game_activity_ram_saver_wiring(self):
        game = read(APP / 'GameActivity.java')
        self.assertIn('RamSaver.appendEnv(env);', game)
        prefs = read(APP / 'Prefs.java')
        self.assertIn('RamSaver.resolve(hasChoice, choice, p != null && p.ramSaver', prefs)
        profile = read(APP / 'Profile.java')
        self.assertIn('p.ramSaver = c.length > 58 && c[58].equals("1");', profile)
        gradle = read(REPO / 'app/build.gradle')
        self.assertIn('def ramSaverOf =', gradle)
        self.assertIn('ramSaverOf(g)', gradle)

    def test_documented(self):
        self.assertIn('LowRamNotice', read(REPO / 'app/README.md'))


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class LowRamNoticeJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='low_ram_notice_') as tmp:
            srcs = [BUILD / 'BuildMemory.java', APP / 'LowRamNotice.java', TEST]
            r = subprocess.run(
                ['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', tmp, *map(str, srcs)],
                capture_output=True, text=True,
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(
                ['java', '-Dstdout.encoding=UTF-8', '-cp', tmp, 'dev.peanuts.app.LowRamNoticeJvmTest'],
                capture_output=True, text=True, encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class RamSaverJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='ram_saver_') as tmp:
            srcs = [APP / 'RamSaver.java', RAM_SAVER_TEST]
            r = subprocess.run(
                ['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', tmp, *map(str, srcs)],
                capture_output=True, text=True,
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(
                ['java', '-Dstdout.encoding=UTF-8', '-cp', tmp, 'dev.peanuts.app.RamSaverJvmTest'],
                capture_output=True, text=True, encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
