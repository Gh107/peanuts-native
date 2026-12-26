"""The launcher's Button mapping (PadMap.java with app/src/jvmtest's PadMapJvmTest): the host's default by position, DM_PAD_MAP specs read and written
as crates/rt-horizon/src/gamepad.rs reads them, and the editor's swap. The source and Switch button names must match the host's. The JVM part is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/app/PadMap.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/PadMapJvmTest.java'
HOST = REPO / 'crates/rt-horizon/src/gamepad.rs'


def names(text, var):
    m = re.search(var + r'(?:\[[^\]]*\])?\s*=\s*\{(.*?)\};', text, re.S)
    return re.findall(r'"([A-Z0-9_]+)"', m.group(1))


def rust_names(text, const):
    m = re.search(r'\nconst ' + const + r': \[.*?\] = \[(.*?)\];', text, re.S)
    return re.findall(r'"([A-Z0-9_]+)"', m.group(1))


class Names(unittest.TestCase):
    def test_same_as_host(self):
        j, r = SRC.read_text(), HOST.read_text(encoding='utf-8')
        self.assertEqual(names(j, 'SOURCES'), rust_names(r, 'SOURCES'))
        self.assertEqual(names(j, 'SWITCH'), rust_names(r, 'SWITCH'))


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class PadMapJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC), str(TEST)], check=True, capture_output=True, text=True)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.PadMapJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
