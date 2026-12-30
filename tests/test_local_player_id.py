"""Peanuts Local: the player ID, the value of DM_UID (dev.peanuts.local.PlayerId, CONTRACT C5). PlayerIdJvmTest checks the byte order against the co-op
module's own parse_uid and put64 (vectors from the C that crates/rt-multiplayer/src/local/ldn.rs replaced, compiled and run once), another user's own Uid, the first user's stored or
new ID (valid, never the fixed constant or zero), and that the HELLO's Uid reads back as the stored value. The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src'
CODE = APP / 'main/java/dev/peanuts/local/PlayerId.java'
TEST = APP / 'jvmtest/java/dev/peanuts/local/PlayerIdJvmTest.java'
USERS = APP / 'main/java/dev/peanuts/app/Users.java'


class Wiring(unittest.TestCase):
    def test_first_user_is_the_hosts_constant(self):
        self.assertIn('static final String FIRST = "78626c000000000153574e4154495645";', USERS.read_text(encoding='utf-8'))
        self.assertIn('FIRST = "78626c000000000153574e4154495645";', CODE.read_text(encoding='utf-8'))


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_player_id(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', str(d), str(CODE), str(TEST)], check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', str(d), 'dev.peanuts.local.PlayerIdJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
