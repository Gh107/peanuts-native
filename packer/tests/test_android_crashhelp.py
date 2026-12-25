"""The step the launcher offers after the GPU driver stopped a game (CrashHelp.java with app/src/jvmtest's CrashHelpJvmTest), and the ids of the error table it knows.
The JVM part is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/app/CrashHelp.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/CrashHelpJvmTest.java'


class CrashHelp(unittest.TestCase):
    def test_ids_are_the_tables(self):
        ids = {line.split('\t')[0] for line in (REPO / 'packer/errors.tsv').read_text(encoding='utf-8').splitlines()}
        used = set(re.findall(r'"([a-z-]+)"\.equals\(error\)', SRC.read_text(encoding='utf-8')))
        self.assertEqual(used, {'crash-try-anyway', 'gpu-lost', 'gpu-hang', 'crash-driver'})
        self.assertLessEqual(used, ids, 'an id CrashHelp waits for is no row of packer/errors.tsv')

    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
    def test_steps(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(SRC), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.CrashHelpJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout, r'^ok \d+')


if __name__ == '__main__':
    unittest.main()
