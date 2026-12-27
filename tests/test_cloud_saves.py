"""JVM tests for the neutral Cloud saves system (3-way sync, ledger, WebDAV fake server, synced folder, UI rules)."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CLOUD = ROOT / 'app/src/main/java/dev/peanuts/cloud'
TEST_DIR = ROOT / 'app/src/jvmtest/java/dev/peanuts/cloud'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class CloudSavesJvm(unittest.TestCase):
    def test_cloud_save_system(self):
        srcs = [
            CLOUD / 'CloudJson.java',
            CLOUD / 'CloudSaveEntry.java',
            CLOUD / 'CloudSaveState.java',
            CLOUD / 'CloudSaveLedger.java',
            CLOUD / 'FolderCloudClient.java',
            CLOUD / 'WebDavCloudClient.java',
            CLOUD / 'CloudSaveText.java',
            TEST_DIR / 'CloudSaveSystemJvmTest.java',
        ]
        with tempfile.TemporaryDirectory() as d:
            cmd = ['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in srcs]
            c = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.cloud.CloudSaveSystemJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
