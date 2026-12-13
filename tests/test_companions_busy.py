"""Companions, against the sources: Remove in a game's Companion section shows that it removes and rests its buttons, as an install does (it showed
nothing until a toast, and Remove could be tapped again while the delete waited for an install's lock), and the Versions page shows its loading with
the app's sliding bar instead of the words "Loading versions…"."""
import unittest
from pathlib import Path

JAVA = Path(__file__).resolve().parents[1] / 'android/app/src/main/java/dev/peanuts'


class Busy(unittest.TestCase):
    def test_remove_is_busy(self):
        src = (JAVA / 'settings/CompanionSection.java').read_text(encoding='utf-8')
        remove = src[src.index('        void remove(String pkg) {'):]
        self.assertLess(remove.index('busy = true; busyText = "Removing the companion…";'), remove.index('new Thread(() -> {'), 'busy before the delete starts')
        post = remove[remove.index('mainUi.post(() -> {'):]
        self.assertTrue(post.split('\n', 2)[1].strip() == 'busy = false;', 'and free again when it ends')
        self.assertIn('SectionUi.add(buttons, ui.button("Remove", SectionUi.DANGER, v -> remove(pkg)), !busy);', src, 'the buttons rest while busy')

    def test_versions_loading_is_shown(self):
        src = (JAVA / 'ui/CompanionVersions.java').read_text(encoding='utf-8')
        self.assertNotIn('Loading versions', src)
        load = src[src.index('        if (loading) {'):src.index('if (loadError != null')]
        self.assertIn('Strip.card(act)', load)
        self.assertIn('bar.setIndeterminate(true);', load)


if __name__ == '__main__':
    unittest.main()
