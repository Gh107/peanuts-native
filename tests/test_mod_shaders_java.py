"""dev.peanuts.mods.ModShaders (the shaders a files mod brings, peanuts-docs/development/android/SHADERS.md "Shaders a mod brings"): which mods of a start still need their shaders
translated (enabled, with files, neither a library nor the answer "none" for this shader version), the DM_VK_SHLIB_MODS line of a start (first mod first), and the
wait's text from the packer's log. Plain Java on the JVM (app/src/jvmtest/java/dev/peanuts/mods/ModShadersJvmTest.java); skipped without a JDK. The
wiring checks say that the start, the install and the packer use it as the host and the tool expect."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src'
SRC = [APP / 'main/java/dev/peanuts/mods/ModShaders.java', APP / 'main/java/dev/peanuts/mods/ModStore.java']
TEST = APP / 'jvmtest/java/dev/peanuts/mods/ModShadersJvmTest.java'


def read(p): return Path(p).read_text(encoding='utf-8')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_rules(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in SRC] + [str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.mods.ModShadersJvmTest'], capture_output=True, text=True, timeout=120)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


class Wiring(unittest.TestCase):
    def test_names_agree(self):
        java = read(SRC[0])
        self.assertIn('ENV = "DM_VK_SHLIB_MODS"', java)
        self.assertIn('PnConfigStrId::ShlibMods', read(REPO / 'crates/rt-vk-backend/src/diag/host/replay_shaders.rs'))
        self.assertIn('"DM_VK_SHLIB_MODS"', read(REPO / 'crates/rt-config/src/strings.rs'))
        self.assertIn('TOOL = "engine/peanuts/mods/mod_shaders.py"', java)
        self.assertTrue((REPO / 'engine/peanuts/mods/mod_shaders.py').is_file())
        self.assertIn("include 'engine/peanuts/mods/*.py'", read(REPO / 'app/build.gradle'))   # the tool reaches the phone in tools.zip
        tool = read(REPO / 'engine/peanuts/mods/mod_shaders.py')
        self.assertIn("NONE, LIB = 'none', 'dmsh_vk.lib'", tool)
        self.assertIn('NONE = "none"', java); self.assertIn('LIB = "dmsh_vk.lib"', java)

    def test_message_numbers(self):   # the client sends and reads the packer's numbers by value (it is in another source set)
        svc = read(APP / 'ondevice/java/dev/peanuts/app/PackService.java')
        self.assertIn('MSG_MOD_SHADERS = 6, MSG_MOD_SHADERS_DONE = 7, MSG_MOD_SHADERS_STOP = 8', svc)
        ui = read(APP / 'main/java/dev/peanuts/build/ModShadersUi.java')
        self.assertIn('Message.obtain(null, 6)', ui); self.assertIn('m.what != 7', ui); self.assertEqual(ui.count('Message.obtain(null, 8)'), 2)

    def test_hooks(self):
        self.assertIn('ModShadersUi.before(this, g.titleId', read(APP / 'main/java/dev/peanuts/app/MainActivity.java'))
        self.assertIn('ModRuntime.shadersEnv(', read(APP / 'main/java/dev/peanuts/app/GameActivity.java'))
        self.assertIn('ModShadersUi.before(a, s.titleId, s.pack, s.home, false', read(APP / 'main/java/dev/peanuts/settings/ModsSection.java'))
        svc = read(APP / 'ondevice/java/dev/peanuts/app/PackService.java')
        self.assertRegex(svc, r'case MSG_MOD_SHADERS:[^\n]*\n\s+modShaders\(m\);')
        self.assertTrue(re.search(r'\{"DM_NUP_FD", ""\}', svc), 'a job\'s .nup descriptor is not passed to the tool\'s workers')


if __name__ == '__main__':
    unittest.main()
