"""Add mod: a mod's zip another app opens ("Open with") or shares, as "Add mod" (dev.peanuts.mods.ModShareActivity). The rules on the JVM (ModShare: what a file
is, which game a zip is for), and that the alias, the activity and the install path are wired as the pickers' install. Skipped parts need a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app'
JAVA = APP / 'src/main/java'


def read(p):
    return Path(p).read_text(encoding='utf-8')


class Wiring(unittest.TestCase):
    def test_alias(self):
        m = read(APP / 'src/main/AndroidManifest.xml')
        alias = m[m.index('android:name="${applicationId}.AddMod"'):]
        alias = alias[:alias.index('</activity-alias>')]
        self.assertIn('android:targetActivity="dev.peanuts.mods.ModShareActivity"', alias)
        self.assertIn('android:label="Add mod"', alias)
        self.assertIn('android.intent.action.VIEW', alias)
        self.assertIn('android.intent.action.SEND', alias)
        for mime in ('application/zip', 'application/x-rar-compressed', 'application/vnd.rar', 'application/x-7z-compressed'):
            self.assertEqual(alias.count(f'android:mimeType="{mime}"'), 2, f'{mime} for Open with and for Share')
        self.assertNotIn('*/*', alias, 'only archives: the app is not offered for every file')
        act = m[m.index('android:name="dev.peanuts.mods.ModShareActivity"'):]
        self.assertIn('android:exported="false"', act[:act.index('/>')], 'reached through the alias only')
        self.assertLess(m.index('android:name="dev.peanuts.mods.ModShareActivity"'), m.index('android:name="${applicationId}.AddMod"'), 'an alias follows its activity')

    def test_one_install_path(self):
        a = read(JAVA / 'dev/peanuts/mods/ModShareActivity.java')
        self.assertIn('dev.peanuts.settings.ModsSection.installShared(', a, 'the Mods section installs it, as a picked zip')
        self.assertNotIn('ModImporter.importFrom', a, 'no second install')
        s = read(JAVA / 'dev/peanuts/settings/ModsSection.java')
        body = s[s.index('public static String installShared('):s.index('public static void sharedShaders(')]
        self.assertIn('ModImportUi.importZipFile(', body)
        self.assertIn('String busy = whyNotAdd();\n        if (busy != null) return', body, 'one import at a time, with the section\'s')
        b = s[s.index('public static String whyNotAdd()'):]
        b = b[:b.index('\n    }\n')]
        self.assertIn('importTitle != null', b)
        self.assertIn('deleteTitle != null', b, 'and never while a mod is being deleted, as Install mod… waits')
        self.assertIn('String[] one = found.size() == 1 ? of(built, found.get(0)) : null;', a, 'Add is offered for a built game only')
        self.assertIn('importTitle = null; importText = null;', body, 'the section is free again at the end, however it ends')

    def test_no_copy_left(self):
        a = read(JAVA / 'dev/peanuts/mods/ModShareActivity.java')
        d = a[a.index('protected void onDestroy()'):]
        d = d[:d.index('\n    }\n')]
        self.assertIn('stop = true;', d, 'a relaunched page stops its copy: one copy at a time, not one a relaunch')
        self.assertIn('h.delete()', d, 'and drops the copy it holds')
        self.assertIn('b.getBoolean("installing")', a, 'a relaunch during an install does not ask again')
        self.assertIn('held = null;', a[a.index('private void install('):], 'the install owns the copy then')
        u = read(JAVA / 'dev/peanuts/mods/ModImportUi.java')
        lp = u[u.index('public static String localPath('):]
        self.assertIn('MediaStore.MediaColumns.DATA', lp, 'a Downloads item is read where it lies, not copied')
        self.assertIn('MediaStore.AUTHORITY.equals(doc.getAuthority())', lp[:lp.index('MediaColumns.DATA')], 'only MediaStore names a path: another app\'s provider could name any')

    def test_a_build_with_mods_ends_at_the_daily_limit(self):
        """Android 15+ ends the app when a dataSync service goes on after onTimeout"""
        s = read(JAVA / 'dev/peanuts/build/ModBuildService.java')
        body = s[s.index('public void onTimeout(int startId, int fgsType)'):]
        body = body[:body.index('\n    }\n')]
        self.assertLess(body.index('cancel()'), body.index('stopForeground(STOP_FOREGROUND_REMOVE)'))
        self.assertIn('if (worker != null && !cancelled) nm.notify(NOTE,', s, 'a late step does not put the notification back')

    def test_import_held(self):
        """A 4 GB mod is minutes of writes: a foreground service holds the process for each of the import's long jobs, and lets go however the job ends"""
        m = read(APP / 'src/ondevice/AndroidManifest.xml')
        self.assertRegex(m, r'<service android:name="dev\.peanuts\.mods\.ModImportHold" android:exported="false" android:foregroundServiceType="dataSync" />')
        h = read(JAVA / 'dev/peanuts/mods/ModImportHold.java')
        self.assertIn('FOREGROUND_SERVICE_TYPE_DATA_SYNC', h)
        self.assertIn('if (holds == 0) { up = false; stopSelf(); }', h, 'a release before onStartCommand stops it there, not before startForeground')
        self.assertIn('public void onTimeout(int startId, int fgsType)', h, "Android 15+'s daily limit ends the hold in time")
        u = read(JAVA / 'dev/peanuts/mods/ModImportUi.java')
        for start, end in (('public static void importFolder(', '"peanuts-mod-import"'), ('public static void importZip(', '"peanuts-mod-copy"'),
                           ('private static void extractAndImport(', '"peanuts-mod-extract"')):
            body = u[u.index(start):]
            body = body[:body.index(end)]
            self.assertEqual(body.count('ModImportHold.hold(a);'), 1, start)
            self.assertLess(body.index('ModImportHold.hold(a);'), body.index('new Thread('), start + ': held on the main thread, before the work starts')
            fin = body[body.rindex('finally'):]
            self.assertIn('UI.post(() -> ModImportHold.release(a));', fin, start + ': let go in a finally, on the main thread')
            self.assertNotIn('return;', body[body.index('new Thread('):body.index('try')], start + ': no way out of the thread before its try')

    def test_words(self):
        a = read(JAVA / 'dev/peanuts/mods/ModShareActivity.java')
        said = ' '.join(re.findall(r'"((?:[^"\\]|\\.)*)"', a))
        for glyph in ('\u00b7', '\u2014', '\u2013', '\u2022'):
            self.assertNotIn(glyph, said)
        self.assertIsNone(re.search(r'[\U0001F300-\U0001FAFF☀-➿]', said), 'no emoji')
        self.assertIn('Extract this', a, 'a RAR or a 7z says what to do')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_rules(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            srcs = [JAVA / 'dev/peanuts/mods/ModShare.java', APP / 'src/jvmtest/java/dev/peanuts/mods/ModShareJvmTest.java']
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', str(d)] + [str(s) for s in srcs], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', str(d), 'dev.peanuts.mods.ModShareJvmTest'], capture_output=True, text=True, timeout=120)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
