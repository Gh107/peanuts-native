"""Android's Clear storage and backup for this app, against the sources: Settings' Clear storage opens dev.peanuts.ui.ClearDataPage (the manifest's
manageSpaceActivity), which says what a clear deletes, with the sizes, before Android's own clear; players lost their saves and builds clearing the data to
get past a setup that did not go on after 0.1.10. The keys, the firmware and the remembered build job stay out of Android's backup and device transfer."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
MAIN = REPO / 'app/src/main'
PAGE = MAIN / 'java/dev/peanuts/ui/ClearDataPage.java'


class Manifest(unittest.TestCase):
    def test_clear_storage_opens_the_page(self):
        m = (MAIN / 'AndroidManifest.xml').read_text(encoding='utf-8')
        app = m[m.index('<application'):m.index('>', m.index('<application'))]
        self.assertIn('android:manageSpaceActivity="dev.peanuts.ui.ClearDataPage"', app)
        self.assertIn('android:hasFragileUserData="true"', app, 'uninstalling asks whether to keep the data')
        self.assertIn('android:dataExtractionRules="@xml/data_extraction_rules"', app)
        page = re.search(r'<activity android:name="dev\.peanuts\.ui\.ClearDataPage"[^>]*/>', m)
        self.assertIsNotNone(page, 'the page is declared')
        self.assertIn('android:exported="false"', page.group(0), 'Settings runs as the system: no other app opens it')

    def test_backup_takes_settings_and_saves_alone(self):
        rules = (MAIN / 'res/xml/data_extraction_rules.xml').read_text(encoding='utf-8')
        self.assertNotIn('<exclude', rules, 'with a list of what goes, nothing else does: a new file stays out until it is named')
        blocks = [re.findall(r'<include domain="(\w+)" path="([^"]+)" />', rules[rules.index(f'<{part}>'):rules.index(f'</{part}>')]) for part in ('cloud-backup', 'device-transfer')]
        self.assertEqual(blocks[0], blocks[1], 'the same for an account and for another device')
        files = {(d, p) for d, p in blocks[0] if d != 'sharedpref'}
        self.assertEqual(files, {(d, p) for d in ('external', 'file') for p in ('saves', 'save')}, 'no keys, firmware, lsfg, nextendo or site folder, and no whole folder')
        prefs = {p for d, p in blocks[0] if d == 'sharedpref'}
        self.assertIn('launcher.xml', prefs)
        for p in ('ondevice.xml', 'games.xml', 'peanuts_site.xml', 'peanuts_site_send.xml', 'peanuts_online.xml'):
            self.assertNotIn(p, prefs, 'the build job and the cards, whose files a new install has not, and the sign-ins')
        src = '\n'.join(p.read_text(encoding='utf-8') for p in (MAIN / 'java').rglob('*.java'))
        for p in prefs:
            self.assertIn('"' + p[:-4] + '"', src, 'a settings file the app has')


class Page(unittest.TestCase):
    def setUp(self):
        self.src = PAGE.read_text(encoding='utf-8')

    def test_says_what_goes_before_the_clear(self):
        for folder in ('"saves"', '"save-backups"', '"packs"', '"save"'):
            self.assertIn(folder, self.src)
        self.assertIn('am.clearApplicationUserData()', self.src, "Android's own clear, only after Delete all")
        self.assertEqual(self.src.count('clearApplicationUserData()'), 1)
        self.assertIn('.setPositiveButton("Delete all", (x, w) -> clear())', self.src)
        self.assertIn('no.requestFocus()', self.src, 'Cancel is the default, for a controller too')
        self.assertIn('finish()', self.src)

    def test_counting_shows(self):
        # the sizes took seconds with many saves or builds, on a page that stayed empty
        on_create = self.src[self.src.index('protected void onCreate('):self.src.index('private AlertDialog counting()')]
        self.assertLess(on_create.index('AlertDialog counting = counting();'), on_create.index('new Thread('), 'the sheet is there before the counting starts')
        self.assertIn('if (isFinishing() || isDestroyed()) return;', on_create, 'Cancel, Back or a page made anew: nothing more from this count')
        self.assertLess(on_create.index('counting.dismiss();'), on_create.index('ask(saves, backups, builds);'))
        counting = self.src[self.src.index('private AlertDialog counting()'):self.src.index('/** What a clear deletes')]
        self.assertIn('bar.setIndeterminate(true);', counting)
        self.assertIn('.setNegativeButton("Cancel", (x, w) -> finish())', counting)
        self.assertIn('d.setOnCancelListener(x -> finish());', counting, 'Back leaves as Cancel does')
        self.assertNotIn('setOnDismissListener', counting, 'the dismiss before the question leaves the page open')

    def test_ui_rules(self):
        strings = ''.join(re.findall(r'"((?:[^"\\]|\\.)*)"', self.src))
        for bad in ('·', '•', ' - ', '–', '—', '!', '…', 'Loading'):
            self.assertNotIn(bad, strings)


if __name__ == '__main__':
    unittest.main()
