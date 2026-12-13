"""Home, part 2 (on top of the five views): the key glyphs follow the controller (dev.peanuts.ui.PadGlyphs, Pads), "New" and the jump by letter
(HomeOrder; on the JVM with android/app/src/jvmtest's HomeOrderJvmTest and PadGlyphsJvmTest, skipped without a JDK), Home's colours from the
chosen cover in every view, Continue, the strip's tick per game, the covers' glide and their flight into a game's page (FlipCovers), a pinch
(HomePinch), the split for a tablet, the layout report for scripts/home_layout.py, and long lists (LazyGrid builds and draws only the
rows near the screen). Y and a long press open the game's page at once,
and the tabs are the states only. The checks below read the sources: what must stay wired."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
UI = REPO / 'android/app/src/main/java/dev/peanuts/ui'
JVM = REPO / 'android/app/src/jvmtest/java/dev/peanuts/ui'


def method(src, signature):
    """The body of the method whose declaration contains signature (up to the closing brace at four spaces)"""
    i = src.index(signature)
    j = src.index('\n    }\n', i)
    return src[i:j]


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def run_test(self, sources, main):
        with tempfile.TemporaryDirectory(prefix='homemore_') as t:
            subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:all', '-Werror', '-d', t] + [str(s) for s in sources], check=True)
            r = subprocess.run(['java', '-cp', t, main], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertRegex(r.stdout, r'^ok \d+')

    def test_order(self):
        self.run_test([UI / 'HomeOrder.java', JVM / 'HomeOrderJvmTest.java'], 'dev.peanuts.ui.HomeOrderJvmTest')

    def test_glyphs(self):
        self.run_test([UI / 'PadGlyphs.java', JVM / 'PadGlyphsJvmTest.java'], 'dev.peanuts.ui.PadGlyphsJvmTest')


class Wiring(unittest.TestCase):
    def setUp(self):
        self.lib = (UI / 'Library.java').read_text(encoding='utf-8')
        self.render = method(self.lib, 'private void render() {')

    def test_glyphs_in_one_place(self):
        panel = (UI / 'BottomPanel.java').read_text(encoding='utf-8')
        self.assertIn('this.key = PadGlyphs.shape(Pads.style(c), key);', panel, 'every key glyph asks the pad in use')
        pads = (UI / 'Pads.java').read_text(encoding='utf-8')
        self.assertIn('if (d.isExternal()) return d;', pads, "an external pad before a handheld's own")
        self.assertIn('Pads.watch(a.getApplicationContext(), PADS);', self.lib)
        self.assertIn(".append(Pads.connected(a)).append(Pads.style(a))", method(self.lib, 'private String signature('), 'Home is drawn again for another pad')

    def test_new_mark(self):
        cover = method(self.lib, 'private Cover cover(Row r, int coverDp, int padDp, boolean marks) {')
        self.assertIn('if (k.fresh && marks) cover.addView(CoverMarks.newPill(a, CoverMarks.size(coverDp), k.letter));', cover)
        self.assertIn('HomeOrder.isNew(added(r), r.used(), System.currentTimeMillis())', self.lib)
        self.assertIn("append(isNew(r) ? 'N' : '-')", method(self.lib, 'private String signature('), 'the mark goes after the first start')

    def test_no_popup_no_extra_tabs(self):
        self.assertFalse((UI / 'HomeOptions.java').exists(), 'Y and a long press open the game page itself')
        bind = method(self.lib, 'private void bind(View v, Cover k, View tile) {')
        self.assertIn('v.setOnLongClickListener(x -> { k.hold.run(); return true; });', bind)
        self.assertIn('Runnable manageOrSheet = r.game != null ? () -> toPage(r, null) : () -> sheet(r.title);', self.lib, 'the cover flies into the page')
        for gone in ('collChip', 'homePins', 'homeHidden', 'homeCollections', '"Played this week"'):
            self.assertNotIn(gone, self.lib, 'the tabs are the states only')

    def test_letters(self):
        keys = self.lib[self.lib.index('private final View.OnKeyListener shoulders'):]
        self.assertIn('if (code == KeyEvent.KEYCODE_BUTTON_L2) { jumpLetter(v, -1, ev.getRepeatCount() > 0); return true; }', keys)
        self.assertIn('if (code == KeyEvent.KEYCODE_BUTTON_R2) { jumpLetter(v, 1, ev.getRepeatCount() > 0); return true; }', keys)
        self.assertIn('LetterRail.show(fr, letters,', self.render)
        self.assertIn('&& (filter != ALL || !PeanutsPrefs.librarySortGrouped(a));', self.render, 'the rail only for a list that reads A to Z')

    def test_motion(self):
        self.assertIn('FlipCovers.run(frame(), was, tiles, icons, PUi.dp(a, 16));', method(self.lib, 'private void glide() {'))
        self.assertIn('glide();', method(self.lib, 'private void nextView(View anchor) {'))
        self.assertIn('decor.post(() -> FlipCovers.toPage(decor, from, bm, PUi.dp(a, 16)));', method(self.lib, 'private void toPage(Row r, String area) {'))
        self.assertIn('cover.setTag(COVER_TAG);', (UI / 'GamePage.java').read_text(encoding='utf-8'))
        shelf = (UI / 'HomeShelf.java').read_text(encoding='utf-8')
        self.assertIn('if (detent >= 0 && d != detent) Haptics.play(this, Haptics.Word.TICK);', shelf)
        self.assertIn('CrackingPeanut nut = new CrackingPeanut(a);', method(self.lib, 'private Cover cover(Row r, int coverDp, int padDp, boolean marks) {'))

    def test_pinch_split_layout(self):
        self.assertIn('HomePinch.watch(a,', self.lib)
        self.assertIn('HomeViews.columns(view, split ? gridDp() : widthDp(), PeanutsPrefs.homeZoom(a, HomeViews.KEYS[view]))', self.render)
        self.assertIn('split = HomeViews.split(view, dual, docked(), widthDp(), heightDp()) && filter != BUILDING;', self.render)
        self.assertIn('m.put("layout", l.layout());', (UI / 'CtlPort.java').read_text(encoding='utf-8'))
        self.assertTrue((REPO / 'scripts/home_layout.py').exists())

    def test_long_lists(self):
        lazy = (UI / 'LazyGrid.java').read_text(encoding='utf-8')
        self.assertIn('final class LazyGrid implements ViewTreeObserver.OnPreDrawListener {', lazy, 'rows are built before the frame that needs them')
        self.assertIn('int vis = near || l.hasFocus() ? View.VISIBLE : View.INVISIBLE;', lazy, 'far rows are not drawn, the focused one always is')
        self.assertIn('if (moved != 0) { page.scrollBy(0, moved); return false; }', lazy, 'a row built above the screen moves nothing on it')
        self.assertIn('if (lazy != null) { lazy.stop(); lazy = null; }', self.render)
        for at in ('private void goTo(int i, boolean focus) {', 'private void splitEnd(List<Row> show) {', 'private void afterRender('):
            self.assertIn('showCover(', method(self.lib, at), 'a jump, the pane and the focus put back build their cover first')
        tape = (UI / 'CoverMarks.java').read_text(encoding='utf-8')
        self.assertIn('                paint(new Canvas(b), w, h);', tape, 'the tape is drawn once a size')

    def test_recent_games(self):
        recent = (REPO / 'android/app/src/main/java/dev/peanuts/launch/RecentGames.java').read_text(encoding='utf-8')
        self.assertIn('private static final int MAX = 4;', recent)
        self.assertIn('int room = Math.max(1, sm.getMaxShortcutCountPerActivity());', recent)


if __name__ == '__main__':
    unittest.main()
