"""Home idle: the 30-second stale check (Library.staleTick → staleCheck, thread peanuts-stale) reads where each game is, not whether it starts.

It called Upstream.games, which runs Game.ready for every listed game: BuildCheck.build, Pack.gameVersion, DumpLayout and Nup.open on every built game's
.nup, every 30 s (a phone with 68 built games: 73 % of a core idle on Home after the pack checks were kept, 67 % of it this thread), and drew Home again
after every tick. staleGames reads only each entry's gameDir, so the check takes Upstream.list (Game.load alone) and draws Home only when a card was hidden
or came back. A game whose file is replaced or removed is still noticed on the next tick (staleGames is unchanged and stats each gameDir)."""
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
UI = REPO / 'android/app/src/main/java/dev/peanuts/ui'


def method(src, head):
    i = src.index(head)
    depth = 0
    for j in range(src.index('{', i), len(src)):
        depth += {'{': 1, '}': -1}.get(src[j], 0)
        if depth == 0: return src[i:j + 1]
    raise AssertionError(head)


class StaleCheck(unittest.TestCase):
    def setUp(self):
        self.lib = (UI / 'Library.java').read_text(encoding='utf-8')
        self.up = (UI / 'Upstream.java').read_text(encoding='utf-8')

    def test_list_reads_no_pack(self):
        lst = method(self.up, 'static List<Entry> list(Context c) {')
        self.assertIn('getDeclaredMethod("load", Context.class)', lst)
        self.assertNotIn('"ready"', lst, 'no Game.ready: it opens every built game\'s .nup')
        self.assertNotIn('invoke(null, g)', lst)

    def test_tick_uses_the_light_list(self):
        chk = method(self.lib, 'private void staleCheck() {')
        self.assertIn('List<Upstream.Entry> list = Upstream.list(a);', chk)
        self.assertNotIn('Upstream.games(', chk)
        self.assertIn('"peanuts-stale"', chk)

    def test_stale_games_needs_only_the_path(self):
        sg = method(self.lib, 'private static boolean staleGames(List<Upstream.Entry> list, Activity act) {')
        for field in ('e.ready', 'e.packDir', 'e.titleId', 'e.name'):
            self.assertNotIn(field, sg, 'staleGames must keep reading gameDir only, or the light list is not enough')
        self.assertIn('if (new File(gameDir).exists()) { missingSince.remove(gameDir); continue; }', sg, 'a removed or returned file is still seen every tick')
        self.assertIn('changed = !hiddenUnmounted.equals(hiddenNow);', sg)
        self.assertIn('return changed;', sg)

    def test_redraw_only_on_a_change(self):
        chk = method(self.lib, 'private void staleCheck() {')
        self.assertIn('changed = staleGames(list, a);', chk)
        self.assertIn('if (redraw && current == this && box != null && box.isAttachedToWindow()) render();', chk)
        self.assertEqual(chk.count('render();'), 1)


if __name__ == '__main__':
    unittest.main()
