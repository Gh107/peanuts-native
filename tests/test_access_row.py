"""Home's "Allow file access", against the sources: a row over the tabs' line, in its place, so nothing on Home moves (on a wide screen it covers
Continue too). It was a card with a heading, a paragraph and a large button above the games, which pushed them half off a landscape screen. When it
shows stays as it was: no All files access, and a game outside the app's storage or no game yet."""
import unittest
from pathlib import Path

UP = Path(__file__).resolve().parents[1] / 'android/app/src/main/java/dev/nxnative/android'
UI = Path(__file__).resolve().parents[1] / 'android/app/src/main/java/dev/peanuts/ui'


class AccessRow(unittest.TestCase):
    def setUp(self):
        self.main = (UP / 'MainActivity.java').read_text(encoding='utf-8')
        self.lib = (UI / 'Library.java').read_text(encoding='utf-8')

    def test_when_it_shows(self):
        self.assertNotIn('accessCard', self.main, "Home's card is gone")
        self.assertIn('if (gameBox != null) dev.peanuts.ui.Library.accessNeeded(this, !Environment.isExternalStorageManager() && listNeedsAccess());', self.main)
        need = self.lib[self.lib.index('public static void accessNeeded('):self.lib.index('public static void accessNeeded(') + 400]
        self.assertIn('if (need == accessNeeded) return;', need)
        self.assertIn('current.shown = null; current.render();', need, 'a change draws Home again, past the signature that keeps it')

    def test_over_the_tabs(self):
        self.assertIn('PUi.add(box, accessNeeded ? underAccess(chips, PUi.dp(a, 4)) : chips, 0, clp);', self.lib)
        self.assertIn('PUi.add(box, accessNeeded ? underAccess(line, PUi.dp(a, 4)) : line, 0, clp);', self.lib, 'the tabs with Continue beside them')
        self.assertIn('PUi.add(box, accessNeeded ? underAccess(line, 0) : line, 0);', self.lib, 'Continue alone')
        self.assertIn('if (accessNeeded && goOn == null && chipRow.getChildCount() == 0) PUi.add(box, accessRow(), 0);', self.lib, 'no line: the row is the first')
        under = self.lib[self.lib.index('private View underAccess('):self.lib.index('/** Continue on a phone held upright')]
        self.assertIn('line.setVisibility(View.INVISIBLE);', under, 'the line keeps its height, without taps, focus or TalkBack')
        self.assertIn('new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);', under, 'the row fills the line')

    def test_the_row(self):
        row = self.lib[self.lib.index('private View accessRow() {'):self.lib.index('private View underAccess(')]
        self.assertIn('c.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> LibrarySettings.openAccessSettings(a)));', row, 'the whole row is Allow')
        self.assertIn('c.setFocusable(true);', row, 'a controller reaches it')
        self.assertIn('track(c, "access", null);', row)
        self.assertIn('Icons.get(a, "lock"', row)
        self.assertIn('if (icon != null) {', row, 'a build without the Peanuts icons gets no empty slot')
        self.assertIn('if (widthDp() >= 600) {', row, 'what the access is for only where it fits beside the words')
        self.assertNotIn('PUi.button(', row, 'no 48 dp button: the row is no taller than the tabs it covers')


if __name__ == '__main__':
    unittest.main()
