"""Peanuts Local on Home's game card (canvas board T2): a ready game whose main imports nn::ldn gets a Play together button on its card on the bottom screen,
the game page's sheet (PlayTogether.open), with the line who it is for and the rooms of its game nearby from a short browse while the card shows. Y stays
Game page (decided 2026-11-30: the controller's only way from Home to a game's page, which has Play together too; the bottom screen takes no key focus,
so the button has no key). On the JVM (PlayTogetherCardJvmTest) the two lines; from the sources the wiring and when the browse runs. The JVM part is
skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'android/app/src'
UI = APP / 'main/java/dev/peanuts/ui'
LOCAL = APP / 'main/java/dev/peanuts/local'
TEST = APP / 'jvmtest/java/dev/peanuts/ui/PlayTogetherCardJvmTest.java'


def read(p):
    return p.read_text(encoding='utf-8')


def body(src, sig):
    i = src.index(sig)
    return src[i:src.index('\n    }\n', i)]


class Wiring(unittest.TestCase):
    def test_the_button_on_a_ready_games_card(self):
        lib = read(UI / 'Library.java')
        self.assertIn('k.second = hold; k.secondLabel = "Game page"; k.together = together(r, () -> bottom(r, tap, hold));', lib, 'Y stays Game page')
        t = body(lib, 'private Runnable together(Row r, Runnable again)')
        self.assertIn('dev.peanuts.local.PlayTogether.offered(r.id(), e.packDir,', t, 'the game page\'s check (LdnGames), read off the main thread')
        self.assertIn('if (BottomScreen.shows(r.id())) again.run();', t, 'the card made again only while its cover has the focus')
        self.assertIn('dev.peanuts.local.PlayTogether.open(a, r.id(), r.name(), e.gameDir, e.packDir, () -> play(r))', t, 'the same sheet, Home\'s own Play')
        self.assertIn('public static void open(Activity a, String titleId, String name, String gameDir, String packDir, Runnable play) {',
                      read(LOCAL / 'PlayTogether.java'))
        self.assertIn('if (ev.getAction() == KeyEvent.ACTION_DOWN && ev.getRepeatCount() == 0 && code == KeyEvent.KEYCODE_BUTTON_Y) {', lib)
        y = body(lib, 'v.setOnKeyListener((x, code, ev) -> {')   # the cover's keys (dev's Home since 2026-11-30)
        self.assertIn('k.second().run();', y, 'Y is the card\'s second action, Game page')
        self.assertNotIn('together', y, 'the cover\'s Y is not Play together')

    def test_a_touch_button_without_a_key(self):
        p = read(UI / 'BottomPanel.java')
        self.assertIn('getWindow().addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE);', p, 'why it has no key: the controller stays on top')
        self.assertIn('cardTogether = keyButton(c, null, dev.peanuts.local.LocalText.PLAY_TOGETHER,', p)
        self.assertNotIn('cardTogether', body(p, 'private void applyKeys()'), 'never a key glyph')
        bind = body(p, 'private void bindCard(BottomScreen.Card k)')
        self.assertIn('PlayTogetherCard.line(dev.peanuts.local.LdnGames.tested(k.titleId))', bind)
        self.assertIn('CardRooms.line(k.titleId)', bind)
        self.assertIn('PUi.pair(c, cardSecond, cardTogether)', p, 'beside Game page, so the card ends above the Settings hint')
        self.assertIn('setHint(cardFits())', body(p, 'void showCard(BottomScreen.Card k)'), 'a card that still reaches it hides the hint, nothing covers its text')

    def test_browses_only_while_the_card_shows(self):
        bs = read(UI / 'BottomScreen.java')
        rooms = body(bs, 'private static void rooms()')
        for cond in ('c.together != null', 'started', 'ownerFocused', 'launch == null', 'openSettings != null', 'showing()'):
            self.assertIn(cond, rooms)
        self.assertIn('CardRooms.browse(owner, on ? c.titleId : null,', rooms)
        for sig in ('private static void show()', 'private static void hide()', 'private static void dismiss()', 'static void launching('):
            self.assertIn('rooms();', body(bs, sig), sig)
        self.assertRegex(bs, r'ownerFocused = f;\n\s*rooms\(\);', 'a dialog stops it')
        self.assertRegex(bs, r'started = false;\n\s*rooms\(\);', 'Home stopped stops it')
        cr = read(UI / 'CardRooms.java')
        self.assertIn('static final long REST_MS = 600, BROWSE_MS = 15000;', cr, 'not while the D-pad passes; at most 15 s per focus')
        browse = body(cr, 'static void browse(')
        self.assertLess(browse.index('end.run();'), browse.index('if (id == null) return;'), 'any other game, or none, ends the browse first')
        self.assertIn('UI.postDelayed(end, BROWSE_MS);', browse)
        self.assertIn('UI.postDelayed(start, REST_MS);', browse)

    def test_counts_as_the_sheet_does(self):
        cr = read(UI / 'CardRooms.java')
        # the card counts with the sheet's own rule (RoomBrowser.nearby: this title's protocol-1 rooms, whatever their version, mods or players)
        self.assertIn('int n = RoomBrowser.nearby(rooms, id);', cr)
        rb = read(LOCAL / 'RoomBrowser.java')
        near = rb[rb.index('public static int nearby('):]
        self.assertIn('f.txt.version == RoomTxt.VERSION && f.txt.titleId != null && f.txt.titleId.equalsIgnoreCase(titleId)', near[:400])
        # the first room's name for "1 room nearby: <name>'s room" is picked with the same rule
        self.assertIn('Predicate<RoomBrowser.Found> ours = f -> f.txt.version == RoomTxt.VERSION && f.txt.titleId != null && f.txt.titleId.equalsIgnoreCase(id);', cr)

    def test_texts(self):
        for f in (UI / 'PlayTogetherCard.java', UI / 'CardRooms.java'):
            for s in re.findall(r'"((?:[^"\\]|\\.)*)"', read(f)):
                for bad in ('—', '–', '·', ' • ', '...', '…', '!'):
                    self.assertNotIn(bad, s, f'{f.name}: "{s}" (UI-RULES.md)')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_play_together_card(self):
        srcs = [UI / 'PlayTogetherCard.java', TEST]
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d] + [str(s) for s in srcs], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.ui.PlayTogetherCardJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
