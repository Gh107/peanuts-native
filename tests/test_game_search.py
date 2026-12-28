"""The search of Settings › About › Games (dev.peanuts.ui.GameSearch): the matching and order on the JVM (app/src/jvmtest's GameSearchJvmTest, run on
a small list and on the app's own game catalog; skipped without a JDK), and the wiring: a card opens the game's page (GameCatalogPage, an activity the second
screen follows), Back leaves the search field before Settings, Home's Find leads here when none of the player's games matches."""
import json
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src'
UI = APP / 'main/java/dev/peanuts/ui'
CATALOG = APP / 'main/res/raw/peanuts_games.json'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='gamesearch_') as t:
            games = json.loads(CATALOG.read_text(encoding='utf-8'))['games']
            lines = ['\t'.join((g['title_id'], g['name'], ','.join(g.get('aka') or []), ','.join(str(b['number']) for b in g['builds']))) for g in games]
            (Path(t) / 'catalog.tsv').write_text('\n'.join(lines) + '\n', encoding='utf-8', newline='\n')
            subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', t, str(UI / 'GameSearch.java'),
                            str(APP / 'jvmtest/java/dev/peanuts/ui/GameSearchJvmTest.java')], check=True)
            r = subprocess.run(['java', '-cp', t, 'dev.peanuts.ui.GameSearchJvmTest', str(Path(t) / 'catalog.tsv')], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout, r'^ok \d+')

    def test_kit_builds(self):
        with tempfile.TemporaryDirectory(prefix='kitbuilds_') as t:
            subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', t, str(UI / 'KitBuilds.java'),
                            str(APP / 'jvmtest/java/dev/peanuts/ui/KitBuildsJvmTest.java')], check=True)
            r = subprocess.run(['java', '-cp', t, 'dev.peanuts.ui.KitBuildsJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout, r'^ok \d+')


class Wiring(unittest.TestCase):
    def test_the_list_is_the_kits(self):
        cat = (UI / 'GameCatalog.java').read_text(encoding='utf-8')
        self.assertIn('for (PnkFeedClient.FeedEntry k : feed.entries)', cat, 'every game with a kit in the feed is listed')
        self.assertIn('all = out.isEmpty() ? own(c) : Collections.unmodifiableList(out);', cat, "the app's own list only until a feed was read")
        self.assertIn('PnkFeedClient.syncFeedManual(app, null)', (UI / 'AboutPage.java').read_text(encoding='utf-8'), 'Check now works while downloads are off')
        kits_ui = (UI / 'KitsUi.java').read_text(encoding='utf-8')
        self.assertIn('if (snap.signatureVerified && !snap.entries.isEmpty()) lastFetched = snap;', kits_ui, 'empty or unverified snapshots must not block About -> Games refresh')
        for fname in ('KitsPage.java', 'KitFile.java', 'KitWork.java'):
            src = (UI / fname).read_text(encoding='utf-8')
            self.assertIn('KitsUi.cacheSnapshot(', src, f'{fname} caches verified feed sync snapshots')

    def test_page(self):
        self.assertRegex((APP / 'main/AndroidManifest.xml').read_text(encoding='utf-8'), r'<activity android:name="dev\.peanuts\.ui\.GameCatalogPage"[^\n]*android:exported="false"')
        self.assertIn('GameCatalogPage.class.getName()', (UI / 'AppScreens.java').read_text(encoding='utf-8'), 'the second screen follows the page')
        about = (UI / 'AboutPage.java').read_text(encoding='utf-8')
        self.assertIn('GameCatalogPage.open(a, g.titleId)', about)
        page = (UI / 'GameCatalogPage.java').read_text(encoding='utf-8')
        self.assertIn('String area = "Ready".equals(state) ? null : GameAreas.BUILD;', page, 'Open game page: a ready game on its tiles, else at its Build area')
        self.assertIn('public static void open(android.app.Activity act, String titleId, String area)', (APP / 'main/java/dev/peanuts/app/GamePagePort.java').read_text(encoding='utf-8'))
        self.assertIn('GameSearch.find(GameCatalog.searchList(all), query)', about)

    def test_known_issues(self):
        page = (UI / 'GameCatalogPage.java').read_text(encoding='utf-8')
        self.assertIn('for (KitNotes.Note n : Kits.known(this, game.titleId)) s.row(n.text, KitNotes.by(n.authors));', page)
        self.assertIn('AboutData.REPO + "/issues?q=" + game.titleId', page, "the players' reports, found by the title ID")
        self.assertIn('if (s.label.equals("Known issues")) {', page, 'the second screen shows an issue whole, not as a one-line row title')
        self.assertIn('if (code == KeyEvent.KEYCODE_BUTTON_A && aPressed)', page, 'A with nothing in focus presses the button, on a press the page saw (AYN Thor: the first A was lost)')

    def test_back_and_home(self):
        self.assertIn('if (AboutPage.onBack(a)) return true;', (UI / 'SettingsPage.java').read_text(encoding='utf-8'))
        lib = (UI / 'Library.java').read_text(encoding='utf-8')
        self.assertIn('int supported = AboutPage.matches(a, find);', lib[lib.index('private void noHit()'):])
        self.assertIn('AboutPage.search(words);', lib)
        self.assertIn('if (BottomScreen.toSettings()) SettingsPage.go(a, "About");', lib)

    def test_ui_rules(self):
        for f in ('GameCatalog.java', 'GameCatalogPage.java', 'AboutPage.java'):   # GameSearch has no player text, only patterns
            src = (UI / f).read_text(encoding='utf-8')
            strings = ''.join(re.findall(r'"((?:[^"\\]|\\.)*)"', src))
            for bad in ('·', '•', ' - ', '–', '—', '!', '...', '…'):
                self.assertNotIn(bad, strings, f'{f}: {bad!r} in its text')


if __name__ == '__main__':
    unittest.main()
