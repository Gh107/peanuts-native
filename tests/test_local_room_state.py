"""Peanuts Local: the room the host reports to the app (dev.peanuts.Bridge.localRoom, read by dev.peanuts.local.RoomState). RoomStateJvmTest
checks the parse on the JVM: a host's open room, a station that joined, a room that was left with its reason, no co-op node, and lines that
do not fit. The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'android/app/src'
STATE = APP / 'main/java/dev/peanuts/local/RoomState.java'
TEST = APP / 'jvmtest/java/dev/peanuts/local/RoomStateJvmTest.java'
BRIDGE = APP / 'main/java/dev/peanuts/Bridge.java'


class Wiring(unittest.TestCase):
    def test_bridge_declares_the_entry_points(self):
        b = BRIDGE.read_text(encoding='utf-8')
        self.assertIn('public static native String localRoom();', b)
        self.assertIn('public static native int localKick(int node);', b)
        self.assertIn('RoomState.parse(localRoom())', b)

    def test_reading_the_room_never_makes_the_node(self):
        # the app may ask before the start's environment holds DM_COOP; dm_coop_node()'s pthread_once would then leave the run without a node
        c = (REPO / 'dm/peanuts/peanuts_local.c').read_text(encoding='utf-8')
        self.assertIn('local_room(dm_coop_node_made(), out, cap)', c)
        self.assertIn('local_kick(dm_coop_node_made(), node)', c)
        self.assertNotRegex(c, r'dm_coop_node\(\)')
        h = (REPO / 'dm/host/hle_coop.c').read_text(encoding='utf-8')
        self.assertIn('atomic_store(&g_node_made, g_node);', h)
        self.assertIn('coop_node *dm_coop_node_made(void) { return atomic_load(&g_node_made); }', h)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_room_state(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', str(d), str(STATE), str(TEST)], check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', str(d), 'dev.peanuts.local.RoomStateJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
