"""A stop by the player ends the game process with a kill that skips every cleanup. Each such stop goes through
ExitWatch.stopped(), which tells the host (Native.stopping, nxlaunch.c, libnxhost.map's pn_compile_ended and pn_guard_stop) before the kill,
so the compile guard (crates/rt-pso compile_guard.rs) and the prewarm guard (crates/rt-gpu-hal guard.rs, DM_VK_ADAPT) do not take the stop for a driver's crash."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
JAVA = REPO / 'app/src/main/java/dev/peanuts'
KILL = 'killProcess(android.os.Process.myPid())'
# The player's stops in the game process: the in-game menu, the side panel, the mods restart, the end notice, the adb control.
STOPS = ['app/InGamePanel.java', 'app/SidePanel.java', 'app/ModsPanel.java', 'app/GameActivity.java', 'ctl/GameLink.java']

# What the stop calls in the host, the one without a lock first
HOST = (('pn_compile_ended', 'crates/rt-pso/src/compile_guard.rs'), ('pn_guard_stop', 'crates/rt-gpu-hal/src/guard.rs'))


class StopPathsTest(unittest.TestCase):
    def test_every_stop_tells_exit_watch_before_the_kill(self):
        for rel in STOPS:
            text = (JAVA / rel).read_text(encoding='utf-8')
            kills = [m.start() for m in re.finditer(re.escape(KILL), text)]
            self.assertTrue(kills, f'{rel}: no kill of its own process (update STOPS)')
            for k in kills:
                before = text[max(0, k - 1200):k]
                self.assertIn('ExitWatch.stopped()', before, f'{rel}: a kill at offset {k} without ExitWatch.stopped() before it')

    def test_exit_watch_tells_the_host(self):
        w = (JAVA / 'app/ExitWatch.java').read_text(encoding='utf-8')
        body = w[w.index('public static void stopped()'):]
        body = body[:body.index('\n    }')]
        self.assertLess(body.index('Native.stopping()'), body.index('append('), 'ExitWatch.stopped() calls Native.stopping() first')
        self.assertIn('static native void stopping();', (JAVA / 'app/Native.java').read_text(encoding='utf-8'))
        c = (REPO / 'app/src/main/cpp/nxlaunch.c').read_text(encoding='utf-8')
        stopping = c[c.index('Java_dev_peanuts_app_Native_stopping(JNIEnv *env, jclass cls) {'):]
        stopping = stopping[:stopping.index('}')]
        m = (REPO / 'app/host/libnxhost.map').read_text(encoding='utf-8')
        for name, source in HOST:
            self.assertIn(f'#pragma weak {name}', c)
            self.assertIn(f'if ({name}) {name}();', stopping)
            self.assertRegex(m[:m.index('local:')], rf'\n\s+{name};', 'exported: under global, not local')
            self.assertRegex((REPO / source).read_text(encoding='utf-8'), rf'#\[unsafe\(no_mangle\)\]\s+pub extern "C" fn {name}\(\)')
        self.assertLess(stopping.index('pn_compile_ended();'), stopping.index('pn_guard_stop();'), 'the one without a lock first')

    def test_a_host_that_returns_ends_its_compiles_before_the_exit(self):
        c = (REPO / 'app/src/main/cpp/nxlaunch.c').read_text(encoding='utf-8')
        body = c[c.index('int rc = nxhost_main('):]
        self.assertLess(body.index('if (pn_compile_ended) pn_compile_ended();'), body.index('_exit(rc);'))

    def test_a_shader_capture_boot_leaves_the_guard_off(self):
        # the build's process ends it from outside (RuntimeShaders.endGame), past ExitWatch
        s = (JAVA / 'build/ShaderCapture.java').read_text(encoding='utf-8')
        self.assertIn('env.add("DM_VK_ADAPT=0");', s)


if __name__ == '__main__':
    unittest.main()
