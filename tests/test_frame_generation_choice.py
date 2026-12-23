"""Frame generation as a choice of generator (Off, ZeroFG, LSFG), as the Upscaler is a choice: the JVM part (app/src/jvmtest's FrameGenChoiceJvmTest, skipped without
a JDK) checks the lists, the host's switches and the move from the older on / off switch; the rest checks that Settings, the game page and the in-game panel use it,
that LSFG is never replaced by ZeroFG, and that the in-game panel switches the generator live (vka_framegen.c, nxhost_framegen_backend_set)."""
from pathlib import Path
import os
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / 'app/src/main/java/dev/peanuts/app'


def read(p):
    return p.read_text(encoding='utf-8')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='fgchoice_') as t:
            subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', t, str(SRC / 'FrameGenChoice.java'), str(SRC / 'LosslessDll.java'),
                            str(ROOT / 'app/src/jvmtest/java/dev/peanuts/app/FrameGenChoiceJvmTest.java')], check=True)
            own = [os.environ['PN_LOSSLESS_DLL']] if os.environ.get('PN_LOSSLESS_DLL') else []   # the player's own copy, never in the repository
            r = subprocess.run(['java', '-cp', t, 'dev.peanuts.app.FrameGenChoiceJvmTest', *own], capture_output=True, text=True, encoding='utf-8')
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout, r'^ok \d+')


class Wiring(unittest.TestCase):
    def test_the_start_sends_the_choice(self):
        lsfg = read(SRC / 'Lsfg.java')
        self.assertIn('env.addAll(FrameGenChoice.env(choice(c, titleId)));', lsfg)
        self.assertNotIn('DM_LSFG=" + (on(c, titleId)', lsfg, 'on / off is the choice now')
        self.assertIn('for (String k : old) e.remove(k);', lsfg, 'the older switch is moved once')
        self.assertIn('private static SharedPreferences prefs(Context c) { migrate(c); return Prefs.of(c); }', lsfg, 'every read moves it first')
        self.assertNotIn('Native.', lsfg[lsfg.index('static void migrate('):lsfg.index('private static SharedPreferences prefs(')],
                         "the launcher's process has no host: no Native call while moving")

    def test_settings_game_page_and_panel_use_the_choice(self):
        main = read(SRC / 'MainActivity.java')
        self.assertIn('int[] o = Lsfg.offered(this, Lsfg.choice(this));', main, 'what the DLL holds is offered')
        self.assertIn('pick("Frame generation", FrameGenChoice.labels(o)', main, "Settings' row is a list, as the Upscaler's")
        self.assertIn('if (Lsfg.needsDll(this, null)) pickLosslessDll();', main, 'LSFG without a DLL opens the picker')
        self.assertIn('fgOptionsRow.view.setVisibility(BuildConfig.NX_LSFG && Lsfg.on(this)', main)
        self.assertNotIn('Lossless.dll missing', main)
        page = read(SRC / 'GameSettings.java')
        self.assertIn('choose(a, "Frame generation \\u00B7 " + g.name, FrameGenChoice.labels(o)', page, "the game's own choice, Default first")
        self.assertIn('if (Lsfg.needsDll(a, g.titleId)) a.pickLosslessDll();', page)
        lsfg = read(SRC / 'Lsfg.java')
        self.assertNotIn('CheckBox', lsfg, 'no on / off box: a list')
        self.assertIn('lsfgOnly.setVisibility(v == FrameGenChoice.LSFG ? View.VISIBLE : View.GONE);', lsfg, 'motion estimation for LSFG only')
        self.assertIn('lsfg4Only.setVisibility(v == FrameGenChoice.LSFG4 ? View.VISIBLE : View.GONE);', lsfg, 'its own for LSFG 4, with Auto')

    def test_in_game_switches_live(self):
        lsfg = read(SRC / 'Lsfg.java')
        push = lsfg[lsfg.index('static void push(Context c, String titleId) {'):]
        self.assertLess(push.index('Native.frameGenBackendSet('), push.index('Native.frameGenSet('), 'the generator before on / off')
        self.assertIn('if (enabled && !b.equals(sentBackend)) { Native.frameGenBackendSet(b); sentBackend = b; }', push,
                      "only a change of generator is sent: a target change leaves env.txt's DM_FG_BACKEND alone")
        self.assertIn('sentBackend = backendOf(c, titleId);', lsfg, 'what the run started with')
        main = read(SRC / 'MainActivity.java')
        dll = main[main.index('if (request == PICK_DLL) {'):]
        self.assertIn('if (settingsGame != null) gameSettingsAgain();', dll[:dll.index('return;')], "the game page's row after a DLL is picked")
        launch = read(ROOT / 'app/src/main/cpp/nxlaunch.c')
        for k in ('#pragma weak nxhost_framegen_backend\n', '#pragma weak nxhost_framegen_backend_set', 'Java_dev_peanuts_app_Native_frameGenBackend(',
                  'Java_dev_peanuts_app_Native_frameGenBackendSet('):
            self.assertIn(k, launch)
        fg = read(ROOT / 'engine/gfx/vk_android/vka_framegen.c')
        self.assertIn('if (F.state && pn_fg_backend_switch(live, F.ask)) {', fg)
        self.assertIn('if (F.state < 0) { F.state = pn_fg_backend_state_when_off(F.state); F.be = NULL; atomic_store(&g_backend, -1); }', fg,
                      'Off after a failure says off, and the next on tries again')
        self.assertIn('return L.mods.n || pn_vkb_lsfg31_load(why, n);', fg, 'switching back to LSFG reads the DLL once')

    def test_a_picked_dll_stays(self):
        lsfg = read(SRC / 'Lsfg.java')
        find = lsfg[lsfg.index('static File find(Context c) {'):]
        self.assertLess(find.index('if (picked)'), find.index('for (String p : where)'), 'the picked one before the known places')
        install = lsfg[lsfg.index('static String install(Context c, Uri uri) {'):]
        self.assertLess(install.index('looksLikeDll(fresh)'), install.index('fresh.renameTo('), 'a file that is no DLL never replaces the one in use')
        self.assertIn('Lsfg.forgetPicked(MainActivity.this)', read(SRC / 'MainActivity.java'), 'and the player can take it back')

    def test_overlay_names_the_generator(self):
        ov = read(SRC / 'Overlay.java')
        self.assertIn('FrameGenChoice.running(Native.frameGenBackend())', ov)
        self.assertNotIn('"LSFG"', ov)

    def test_reset_forgets_it(self):
        self.assertIn('"fg_choice"', read(SRC / 'Prefs.java').split('GAME_SETTINGS')[1].split(';')[0])


if __name__ == '__main__':
    unittest.main()
