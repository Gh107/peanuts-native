"""Mods and amiibo, against the sources: a mod's switch rests while its write runs (two quick flips wrote side by side and whichever landed last won,
maybe not the last flip), in the game page's Mods section and in the in-game Mods tab; and an amiibo import shows a sheet with the sliding bar while
the picked files are read (a folder of many files showed nothing until the toast)."""
import unittest
from pathlib import Path

JAVA = Path(__file__).resolve().parents[1] / 'android/app/src/main/java/dev/peanuts'


def read(rel):
    return (JAVA / rel).read_text(encoding='utf-8')


class Busy(unittest.TestCase):
    def test_mods_section_switch_rests(self):
        src = read('settings/ModsSection.java')
        self.assertIn('(b, on) -> setEnabled(m, on, b));', src)
        fn = src[src.index('private void setEnabled(ModStore.Mod m, boolean on, android.widget.CompoundButton b) {'):src.index('/** Change order:')]
        self.assertLess(fn.index('b.setEnabled(false);'), fn.index('new Thread(() -> {'))
        self.assertTrue(fn[fn.index('MAIN.post(() -> {'):].split('\n', 2)[1].strip() == 'b.setEnabled(true);', 'free again when the write lands')

    def test_mods_tab_switch_rests(self):
        src = read('mods/ModsTab.java')
        sw = src[src.index('boolean[] reverting = {false};'):src.index('/** Restart the game to apply')]
        self.assertLess(sw.index('v.setEnabled(false);'), sw.index('new Thread(() -> {'))
        self.assertTrue(sw[sw.index('UI.post(() -> {'):].split('\n', 2)[1].strip() == 'v.setEnabled(true);')
        self.assertIn('r.setOnClickListener(v -> { if (sw.isEnabled()) sw.toggle(); });', sw, "the row's tap flips a resting switch no more (toggle() ignores enabled)")

    def test_amiibo_import_sheet(self):
        src = read('amiibo/AmiiboPage.java')
        res = src[src.index('public static boolean result(Activity a, int request, int result, Intent data) {'):]
        self.assertLess(res.index('wait.show();'), res.index('new Thread(() -> {'), 'the sheet shows before the files are read')
        self.assertIn('bar.setIndeterminate(true);', res)
        self.assertIn('if (wait.isShowing() && !a.isDestroyed()) wait.dismiss();', res)
        self.assertNotIn('setCancelable(false)', res[:res.index('"peanuts-amiibo-import"')], 'Back hides it; the import goes on to its toast')


if __name__ == '__main__':
    unittest.main()
