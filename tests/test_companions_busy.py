"""Build kits and companions while something runs, against the sources: a row and a version show their own progress and rest their button, the versions
show their loading with the app's sliding bar, and Remove asks first and deletes off the main thread."""
import unittest
from pathlib import Path

UI = Path(__file__).resolve().parents[1] / 'app/src/main/java/dev/peanuts/ui'


def read(name): return (UI / name).read_text(encoding='utf-8')


class Busy(unittest.TestCase):
    def test_a_row_says_how_far_it_is(self):
        row = read('KitRow.java')
        step = row[row.index('    private void step() {'):row.index('    void show(KitShelf.Item i) {')]
        self.assertIn('bar.setProgress(s.permille());', step)
        self.assertIn('go.setVisibility(GONE);', step, 'its button rests meanwhile')
        self.assertIn('KitWork.unlisten(onListen); super.onDetachedFromWindow();', row, 'a row that is gone listens no more')

    def test_versions_loading_is_shown(self):
        src = read('KitVersions.java')
        self.assertIn('wait.setIndeterminate(true);', src[src.index('ProgressBar wait = Strip.card(a);'):])
        self.assertIn('if (KitWork.of(item.key()) == null || !KitWork.of(item.key()).runs()) e.run.run();', src, 'one version at a time')

    def test_remove_asks_and_works_off_the_main_thread(self):
        src = read('KitAsk.java')
        remove = src[src.index('    static void remove(Activity a, KitShelf.Item i, Runnable again) {'):]
        self.assertLess(remove.index('Steps busy = new Steps('), remove.index('new Thread('), 'said before the delete starts, and nothing else can be tapped')
        self.assertLess(remove.index('new Thread('), remove.index('CompanionPort.remove('))
        self.assertIn('busy.close();', remove)


if __name__ == '__main__':
    unittest.main()
