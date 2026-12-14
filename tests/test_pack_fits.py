"""Build all's answers kept across starts (PackFits, BuildPipeline.upToDateKept): every cold start read every built game's code and shader library again for
the same answer (a phone with 68 built games kept a core busy for 20 minutes and more, idle on Home), and the Build all button waited for the same check
without saying so.

The pure half runs on the JVM (android/app/src/jvmtest/java/dev/peanuts/build/PackFitsJvmTest.java: kept, read back by a new start, another stamp, forgotten,
a damaged file, the stamps of a pack, a game file, an .nsp with its update, a dump folder, the cap); skipped without a JDK. The source checks say that the
pipeline makes the stamp from what upToDate reads and that Home and Build all use it."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'android/app/src'
BUILD = APP / 'main/java/dev/peanuts/build'


def read(p):
    return Path(p).read_text(encoding='utf-8')


def method(src, head):
    i = src.index(head)
    depth = 0
    for j in range(src.index('{', i), len(src)):
        depth += {'{': 1, '}': -1}.get(src[j], 0)
        if depth == 0: return src[i:j + 1]
    raise AssertionError(head)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_rules(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d + '/classes', str(BUILD / 'PackFits.java'),
                                str(APP / 'jvmtest/java/dev/peanuts/build/PackFitsJvmTest.java')], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            (Path(d) / 'w').mkdir()
            r = subprocess.run(['java', '-cp', d + '/classes', 'dev.peanuts.build.PackFitsJvmTest', d + '/w'], capture_output=True, text=True, timeout=300)
            self.assertEqual(r.returncode, 0, r.stderr[-3000:])
            self.assertEqual(r.stdout.strip(), 'ok')


class Wiring(unittest.TestCase):
    def test_no_android(self):
        self.assertNotIn('import android', read(BUILD / 'PackFits.java'))

    def test_stamp(self):
        p = read(BUILD / 'BuildPipeline.java')
        st = method(p, 'static String fitsStamp(Context c, File game, String titleId, File packDir) {')
        # the APK: a new install (its time), its commit, rewriter and shader chain
        for s in ('i.lastUpdateTime', 'BuildConfig.NX_COMMIT', 'BuildConfig.NX_DMSH_VK_CHAIN', 'BuildConfig.NX_REWRITER', 'i.versionName', 'i.getLongVersionCode()'):
            self.assertIn(s, st)
        self.assertIn('PackFits.tree(packDir, 3, 20000', st, "the pack's files: pack.tsv, keys, main.orig.bin, the note, shaders/v-<chain>/, variants, the kit record")
        self.assertIn('PackFits.game(game)', st)
        self.assertIn('Upstream.jobFileOf(Upstream.workOf(game, titleId))', st, "the game's build job (PackCheck.rewriting)")
        self.assertIn('Upstream.jobRemembered(c)', st)
        self.assertIn('Kits.fix(c, titleId, packDir)', st, 'a newer kit that asks for a build (Prepare.current)')
        self.assertIn('PackFits.file(Kits.kit(c, titleId))', st, 'the kit a remote APK reads the key and the tables from')
        self.assertIn('if (pack == null || g == null) return null;', st, 'what cannot be told is not kept')
        kept = method(p, 'public static boolean upToDateKept(Context c, File game, String titleId, File packDir) {')
        self.assertIn('boolean r = upToDate(c, game, titleId, packDir);', kept)
        self.assertIn('if (st != null && st.equals(fitsStamp(c, game, titleId, packDir))) fits(c).put(packDir.getPath(), st, r);', kept, 'kept only when nothing changed while it was read')
        self.assertIn('new File(c.getApplicationContext().getFilesDir(), "pack-fits.tsv")', p, "the app's own files")

    def test_home_and_build_all(self):
        lib = read(APP / 'main/java/dev/peanuts/ui/Library.java')
        check = method(lib, 'private void checkPacks(List<LibraryScanner.Title> ts) {')
        self.assertIn('BuildPipeline.upToDateKept(app, t.launch, t.titleId, t.packDir)', check)
        self.assertIn('THREAD_PRIORITY_BACKGROUND', check)
        ask = method(lib, 'private void buildAllAsk() {')
        self.assertIn('BuildPipeline.fitsKnown(app, t.launch, t.titleId, t.packDir)', ask, 'a pack known from an earlier start is not read again')
        self.assertIn('BuildPipeline.upToDateKept(app, t.launch, t.titleId, t.packDir)', ask)
        self.assertNotIn('BuildPipeline.upToDate(', lib, 'every check of Home goes through the kept answers')


if __name__ == '__main__':
    unittest.main()
