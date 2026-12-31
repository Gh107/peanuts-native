"""Share build log (app/src/main/java/dev/peanuts/build/BuildLog*.java, dev/peanuts/ui/BuildLogUi.java; peanuts-docs/players/troubleshooting/builds.md "Share build
log"): the pure half on the JVM (BuildLogJvmTest: the build log, the bundle's names, cutting, the jobs it finds, what never goes in), and the marked lines
that reach it from upstream's files. The JVM part is skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
APP = REPO / 'app/src'
SRC = [APP / 'main/java/dev/peanuts/build/BuildLog.java', APP / 'main/java/dev/peanuts/build/BuildLogBundle.java']
TEST = APP / 'jvmtest/java/dev/peanuts/build/BuildLogJvmTest.java'


class Wiring(unittest.TestCase):
    def test_entry_points(self):
        main = (APP / 'main/java/dev/peanuts/app/MainActivity.java').read_text(encoding='utf-8')
        self.assertIn('v -> dev.peanuts.ui.BuildLogUi.shareLog(this, this::shareLog)', main)
        self.assertIn('dev.peanuts.ui.BuildLogUi.shareLog(this, g.titleId, g.name, null, () -> shareLog(g.titleId))', main)   # Round 42: one Share log row asks which (tests/test_share_log_choice.py)
        ond = (APP / 'ondevice/java/dev/peanuts/app/Ondevice.java').read_text(encoding='utf-8')
        self.assertIn('dev.peanuts.ui.BuildLogUi.card(a, card, ', ond)
        self.assertIn('dev.peanuts.ui.BuildLogUi.shareLog(a, j.titleId(), j.name(), null, null)', ond)
        lib = (APP / 'main/java/dev/peanuts/ui/Library.java').read_text(encoding='utf-8')
        self.assertIn('BuildLogUi.shareLog(a, b.titleId, name, null, null)', lib)
        ew = (APP / 'main/java/dev/peanuts/app/ExitWatch.java').read_text(encoding='utf-8')
        self.assertIn('BuildLogUi.shareRuntime(this, titleId, null, null, null)', main)
        self.assertIn('BuildLogUi.shareRuntime(this, log == null ? null : dev.peanuts.build.BuildLogBundle.titleIdFromLogName(log.getName()), null, log, digest)', main)
        for name, text, hooks in [('MainActivity', main, ['shareLog', 'shareLog', 'shareRuntime', 'shareRuntime']),
                                  ('Ondevice', ond, ['card', 'shareLog']), ('ExitWatch', ew, ['shareLog'])]:
            code = '\n'.join(line.partition('//')[0] for line in text.splitlines())
            self.assertCountEqual(re.findall(r'\bBuildLogUi\.(\w+)\(', code), hooks, name)

    def test_provider(self):
        m = (APP / 'main/AndroidManifest.xml').read_text(encoding='utf-8')
        block = re.search(r'<!-- Share build log.*?/>', m, re.S)
        self.assertIsNotNone(block, 'the provider block')
        self.assertIn('android:name="dev.peanuts.build.BuildLogProvider"', block.group(0))
        self.assertIn('android:authorities="${applicationId}.buildlog"', block.group(0))
        self.assertIn('android:exported="false"', block.group(0))
        p = (APP / 'main/java/dev/peanuts/build/BuildLogProvider.java').read_text(encoding='utf-8')
        self.assertIn('getPackageName() + ".buildlog"', p)
        self.assertIn('if (!"r".equals(mode))', p)

    def test_ctl(self):
        req = (APP / 'main/java/dev/peanuts/ctl/Request.java').read_text(encoding='utf-8')
        self.assertIn('"share_build_log"', req)
        doc = (REPO / 'peanuts-docs/development/CONTROL.md').read_text(encoding='utf-8')
        self.assertIn('`share_build_log`', doc)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class BuildLogJvm(unittest.TestCase):
    def test_rules(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in SRC] + [str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.build.BuildLogJvmTest'], capture_output=True, text=True, timeout=300)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
