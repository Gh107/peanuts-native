"""Rustendo multi-provider JVM test against a local fake HTTP server on 127.0.0.1."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ONLINE = ROOT / 'app/src/main/java/dev/peanuts/online'
TEST_DIR = ROOT / 'app/src/jvmtest/java/dev/peanuts/online'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class RustendoProviderJvm(unittest.TestCase):
    def test_rustendo_fake_server_and_rules(self):
        srcs = [
            ONLINE / 'OnlineCapability.java',
            ONLINE / 'OnlinePlayRow.java',
            ONLINE / 'OnlineStatus.java',
            ONLINE / 'Confirmed.java',
            ONLINE / 'NextendoJson.java',
            ONLINE / 'NextendoApi.java',
            ONLINE / 'NextendoSignIn.java',
            ONLINE / 'NextendoAccount.java',
            ONLINE / 'NextendoFriends.java',
            ONLINE / 'NextendoProfile.java',
            ONLINE / 'NextendoSession.java',
            ONLINE / 'NextendoText.java',
            ONLINE / 'OnlineText.java',
            ONLINE / 'OnlineReportFormat.java',
            ONLINE / 'RustendoAccount.java',
            TEST_DIR / 'NextendoTextJvmTest.java',
            TEST_DIR / 'RustendoAccountJvmTest.java',
        ]
        # RustendoAccount references OnlineProvider.BeatResult; provide a minimal stub for pure-JVM compilation.
        stub = """package dev.peanuts.online;
public interface OnlineProvider {
    final class BeatResult {
        final NextendoAccount.Outcome outcome;
        final String renewedToken;
        final String renewedIdToken;
        BeatResult(NextendoAccount.Outcome outcome, String renewedToken, String renewedIdToken) {
            this.outcome = outcome;
            this.renewedToken = renewedToken;
            this.renewedIdToken = renewedIdToken;
        }
    }
}
"""
        with tempfile.TemporaryDirectory() as d:
            stub_path = Path(d) / 'OnlineProvider.java'
            stub_path.write_text(stub, encoding='utf-8', newline='\n')
            cmd = ['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(stub_path)] + [str(s) for s in srcs]
            c = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.online.RustendoAccountJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr + r.stdout)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
