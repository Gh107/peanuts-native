"""The game starts again after the GPU driver lost the device: the native callback, the Java method it calls, and what differs from a program switch: the save's lock
stays with the process that may still write it, and that process gets the time to end."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src/main/java/dev/peanuts/app'


def read(p):
    return Path(p).read_text(encoding='utf-8')


class GpuLostRestart(unittest.TestCase):
    def test_callback_reaches_java(self):
        c, g = read(REPO / 'app/src/main/cpp/nxlaunch.c'), read(APP / 'ProgramRelay.java')
        self.assertIn('#pragma weak nxhost_gpu_lost_callback', c, 'a host without it starts as before')
        self.assertIn('gpu_lost_setup(env);', c)
        name = re.search(r'GetStaticMethodID\(env, k, "(\w+)", "\(\)Z"\) : NULL;\n    if \(!m \|\| \(!g_vm[^\n]*lost GPU', c)
        self.assertIsNotNone(name)
        self.assertIn(f'static boolean {name.group(1)}()', g)

    def test_relay_waits_for_the_save(self):
        g, p = read(APP / 'ProgramRelay.java'), read(APP / 'ProgramSwitchActivity.java')
        self.assertIn('if (!again) GameActivity.dropLock();', g, 'a save may still be written: its lock goes with the process')
        self.assertIn('|| GameActivity.hostInBackground ||', g[g.index('static boolean restartAfterLoss()'):], 'Android starts no screen from the background')
        kill = int(re.search(r'ms >= \(lost \? (\d+) : 1000\)', p).group(1))
        self.assertGreater(kill, 3000, 'vka_dev.c hang_save_wait gives a save 3 s')

    def test_the_start_after_it_has_the_player_of_this_one(self):
        g, a = read(APP / 'ProgramRelay.java'), read(APP / 'GameActivity.java')
        self.assertIn('hostRunning = true;\n            ProgramRelay.ranWith = new android.content.Intent(getIntent());', a, 'the intent the host was started with')
        self.assertEqual(a.count('ProgramRelay.ranWith = '), 1, 'a screen that comes back to a running host does not replace it')
        self.assertEqual(g.count('.getIntent()'), 1, 'only startedWith reads the screen\'s own, which a return by the app\'s icon cuts short')
        self.assertIn('new Intent(ProgramRelay.startedWith(a))', read(APP / 'ModsPanel.java'), 'the in-game Restart too')


if __name__ == '__main__':
    unittest.main()
