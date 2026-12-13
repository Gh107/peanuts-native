"""The build's percent follows the time a build takes: each part (the import, Prepare's five steps, the run-time shaders, the companion) weighs what it
takes, planned from the times its caller passes in (none yet: a history of this phone's builds can) or fallback figures and the game's shader count, and
from the part's own pace and the packer's shader rate while it runs. The bar never goes back and never leaps; each part's own percent is there beside it.

The pure half runs on the JVM (android/app/src/jvmtest/java/dev/peanuts/build/BuildPercentJvmTest.java: builds played second by second, a long shaders
step, an import and a companion, a slower and a faster shader rate, a heat pause, a resumed build, the run-time shaders' second run, a rewrite beside the
split, times passed in, each part's own percent); skipped without a JDK. The source checks say that the build service and Prepare report every part into it and
that no fixed share of the bar is left."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'android/app/src'
BUILD = APP / 'main/java/dev/peanuts/build'
SRC = [BUILD / 'BuildPercent.java']
TEST = APP / 'jvmtest/java/dev/peanuts/build/BuildPercentJvmTest.java'


def read(p):
    return Path(p).read_text(encoding='utf-8')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class PercentJvm(unittest.TestCase):
    def test_rules(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all,-serial', '-Werror', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in SRC] + [str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.build.BuildPercentJvmTest'], capture_output=True, text=True, timeout=300)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


class Wiring(unittest.TestCase):
    def test_pure(self):
        for s in SRC:
            src = read(s)
            self.assertNotIn('import android', src, s.name)
            self.assertNotIn('org.json', src, s.name)

    def test_service_reports_every_part(self):
        s = read(BUILD / 'BuildService.java')
        self.assertNotIn('IMPORT_END', s, 'no fixed share for the import')
        self.assertNotIn('PREPARE_END', s, 'no fixed share for Prepare')
        # one percent a game's run, planned with the game's shader count and this device's own times (the build history's, BuildTime.measured)
        self.assertIn('percent = new BuildPercent(BuildTime.measured(h == null ? null : h.list()), Upstream.shaderTotal(r.titleId), '
                      'r.companionPackage != null && !r.companionPackage.isEmpty());', s)
        self.assertNotIn('build-times', s)
        # the import by its size and the importer's share, Prepare's steps by Prepare, the run-time shaders and the companion as parts of their own
        self.assertIn('percent.importSize(nupBytes + unpackBytes + checkBytes);', s)
        self.assertIn('percent.at(BuildPercent.IMPORT, Compressed.percent(step, done, total, unpackBytes + checkBytes, nupBytes, 1001) / 1000.0', s)
        self.assertEqual(s.count('percent.skip(BuildPercent.IMPORT, '), 4, 'a .nup or dump, a game imported earlier, and direct NSP/XCI skips')
        self.assertIn('new Prepare(this).weigh(percent);', s)
        self.assertIn('(pct, detail) -> progress("prepare", pct, detail)', s)
        self.assertIn('percent.at(BuildPercent.CAPTURE, pct / 100.0, ', s)
        self.assertIn('percent.finish(BuildPercent.CAPTURE, ', s)
        self.assertIn('BuildPercent.companionFraction(what, done, total)', s)
        self.assertIn('progress("done", 100, message);', s)
        # every progress line of the service takes its percent from it (Prepare's pct is from it too; 100 only when the game is ready)
        for m in re.finditer(r'progress\("(\w+)", ([^,]+(?:\([^)]*\))?)', s):
            ok = m.group(2).startswith('percent.') or m.group(2) == 'pct' or m.group(1) == 'done' and m.group(2) == '100'
            self.assertTrue(ok, 'a fixed percent: ' + m.group(0))

    def test_prepare_weighs_the_job(self):
        p = read(BUILD / 'Prepare.java')
        self.assertNotIn('private static int pct(', p, 'no equal shares for the five steps')
        self.assertEqual(p.count('int pct = weigh(o, si, state);'), 2, 'a build and a build with mods')
        self.assertEqual(p.count('percent.before(stepStates(job));'), 2)
        self.assertIn('sh.optLong("eta", -1)', p, 'the packer\'s shader rate')
        self.assertIn('if (state.isEmpty()) return percent.hold(now);', p, 'a state from before this run holds the bar')
        self.assertIn('private volatile BuildPercent percent = BuildPercent.prepareOnly();', p)
        self.assertNotRegex(p, r'p\.on\(\d+,', 'no fixed percent left in Prepare')
        u = read(BUILD / 'Upstream.java')
        self.assertIn('call(k("Profile"), null, "of", new Class<?>[] {String.class}, titleId);', u)
        self.assertIn('get(p, "shaderTotal")', u)


if __name__ == '__main__':
    unittest.main()
