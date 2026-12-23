"""A build whose dual-screen companion is installed already ends ready when the list of companions cannot be loaded (GitHub issue #2812: Tears of the Kingdom and
Pokémon Brilliant Diamond ended "failed" with "Unable to resolve host api.github.com" after their packs were done, with the companion there from an earlier build).

The rule is Companions.installedOr, run here on a JVM with the real Companions.java: the catalog (dev.peanuts.companion.Catalog) and the installer (dev.peanuts.companion.Installer),
which it calls, are stand-ins, the catalog's without a network. The source checks say that the build's companion step uses it and finishes."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

BUILD = Path(__file__).resolve().parents[1] / 'app/src/main/java/dev/peanuts/build'

FILES = {
    'android/content/Context.java': 'package android.content; public class Context {}',
    'android/util/Log.java': 'package android.util; public final class Log { public static int w(String t, String m) { return 0; } }',
    'dev/peanuts/companion/Catalog.java': '''package dev.peanuts.companion;
public final class Catalog {
    public static final class Item { public String titleId, packageName, version, url, tag, gameName; public long size; }
    public static int compareVersions(String a, String b) { return a.compareTo(b); }
    public static java.util.List<Item> fetch() throws java.io.IOException { throw new java.net.UnknownHostException("Unable to resolve host \\"api.github.com\\""); }
}''',
    'dev/peanuts/companion/Installer.java': '''package dev.peanuts.companion;
public final class Installer {
    public interface Progress { void on(String what, long done, long total); }
    public static boolean installedVerified(java.io.File root, String pkg) { return false; }
    public static void repair(java.io.File root, String pkg, android.content.Context c) {}
    public static String install(Catalog.Item i, java.io.File root, java.io.File cache, Progress p, String build, android.content.Context c) throws java.io.IOException { return null; }
    public static void remove(java.io.File root, String pkg, android.content.Context c) throws java.io.IOException {}
    public static String installedVersion(java.io.File root, String pkg) { return new java.io.File(new java.io.File(root, pkg), "package.json").isFile() ? "1.0.2" : null; }
}''',
    'dev/peanuts/build/OfflineTest.java': '''package dev.peanuts.build;
import java.io.File;
import java.io.IOException;
public final class OfflineTest {
    static void is(Object got, Object want) { if (!want.equals(got)) throw new AssertionError("got " + got + ", want " + want); }
    public static void main(String[] a) throws Exception {
        File root = new File(a[0]);
        IOException why = null;
        try { Companions.fetch(); } catch (IOException e) { why = e; }
        if (why == null || !why.getMessage().contains("could not be loaded") || !why.getMessage().contains("api.github.com")) throw new AssertionError(String.valueOf(why));
        is(Companions.installedOr(root, "There", why), "1.0.2");   // installed by an earlier build: the build goes on with it
        for (String pkg : new String[] {"Absent", "Empty"}) {      // nothing to go on with: what stopped the list, as before
            IOException got = null;
            try { Companions.installedOr(root, pkg, why); } catch (IOException e) { got = e; }
            is(got, why);
        }
        IOException got = null;
        try { Companions.installedOr(null, "There", why); } catch (IOException e) { got = e; }
        is(got, why);
        System.out.println("ok");
    }
}''',
}


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_the_installed_companion_is_enough(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp); src = []
            for rel, text in FILES.items():
                p = d / 'src' / rel; p.parent.mkdir(parents=True, exist_ok=True); p.write_text(text, encoding='utf-8'); src.append(str(p))
            (d / 'root/There').mkdir(parents=True); (d / 'root/Empty').mkdir()
            (d / 'root/There/package.json').write_text('{}', encoding='utf-8')
            c = subprocess.run(['javac', '-encoding', 'UTF-8', '-d', str(d / 'out'), str(BUILD / 'Companions.java'), *src], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', str(d / 'out'), 'dev.peanuts.build.OfflineTest', str(d / 'root')], capture_output=True, text=True, timeout=120)
            self.assertEqual((r.returncode, r.stdout.strip()), (0, 'ok'), r.stderr)


class Wiring(unittest.TestCase):
    def test_the_build_goes_on(self):
        svc = (BUILD / 'BuildService.java').read_text(encoding='utf-8')
        step = svc[svc.index('    private void stepCompanion('):svc.index('    private static String companionStep(')]
        self.assertEqual(step.count('Companions.fetch()'), 1)
        caught = re.search(r'try \{ catalog = Companions\.fetch\(\); \}\s*catch \(IOException e\) \{(.*?)\n        \}', step, re.S)
        self.assertIsNotNone(caught, 'a list that cannot be loaded is caught')
        body = caught.group(1)
        self.assertLess(body.index('if (cancelled) throw e;'), body.index('Companions.installedOr(root, r.companionPackage, e)'), 'a Stop stays a stop')
        self.assertIn('percent.finish(BuildPercent.COMPANION', body, 'the step ends as done')
        self.assertIn('not checked for a newer', body, 'and says what it left out')
        self.assertTrue(body.rstrip().endswith('return;'))


if __name__ == '__main__':
    unittest.main()
