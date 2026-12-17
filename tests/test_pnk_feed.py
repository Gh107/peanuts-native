"""The signed .pnk kit feed and the streaming overlay plan: the Rust side (crates/android-pack-jni's feed and streaming_overlay, tests/feed_overlay.rs)
with cargo, and PnkFeed's Java side on the JVM (app/src/jvmtest's PnkFeedJvmTest). Each part is skipped without its tools."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / 'app/src/main/java/dev/peanuts/build'


class Wiring(unittest.TestCase):
    def test_every_native_method_is_exported(self):
        java = (BUILD / 'PnkNative.java').read_text(encoding='utf-8')
        rust = (ROOT / 'crates/android-pack-jni/src/lib.rs').read_text(encoding='utf-8')
        for m in ('nativeVerifyAndFilterFeed', 'nativePlanStreamingOverlay'):
            self.assertRegex(java, rf'\bnative String {m}\(')
            self.assertIn(f'fn Java_dev_peanuts_build_PnkNative_{m}(', rust)

    def test_feed_uses_the_apps_baseline_window(self):
        rust = (ROOT / 'crates/android-pack-jni/src/lib.rs').read_text(encoding='utf-8')
        self.assertRegex(rust, r'verify_and_filter_feed_json\(\s*&feed,\s*&sig,\s*&pubkey,\s*&installed,\s*EPOCH_FLOOR,\s*EPOCH_CURRENT')


@unittest.skipUnless(shutil.which('cargo'), 'no cargo')
class Rust(unittest.TestCase):
    def test_feed_and_overlay(self):
        r = subprocess.run(['cargo', 'test', '--manifest-path', str(ROOT / 'crates/Cargo.toml'), '--locked', '--offline', '-p', 'android-pack-jni', '-p', 'archives'],
                           cwd=ROOT / 'crates', capture_output=True, text=True)   # crates/.cargo/config.toml: the vendored sources, found from the working folder
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            src = [BUILD / 'PnkNative.java', BUILD / 'PnkFeed.java', ROOT / 'app/src/jvmtest/java/dev/peanuts/build/PnkFeedJvmTest.java']
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, *map(str, src)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.build.PnkFeedJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
