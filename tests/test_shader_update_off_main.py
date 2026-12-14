"""The game page's optional shader update card reads the pack's older shader libraries (Pack.shaderUpdateAvailable, ShaderLibs.header). On an SD card a build
was writing to, that read held the main thread past 5 s: an ANR when the game's page opened (a Discord build log of 0.1.10, Hades on a Xiaomi, its stack
GameSettings.shaderUpdateCard ← Pack.shaderUpdateAvailable ← ShaderLibs.header). The page now shows the answer last read for the pack, asks again off the main
thread (OffMain) and builds the page once more only when the answer changed and the page still shows that game."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
NX = REPO / 'android/app/src/main/java/dev/nxnative/android'
UI = REPO / 'android/app/src/main/java/dev/peanuts/ui'


def method(src, head):
    m = src[src.index(head):]
    return m[:m.index('\n    }\n')]


class OffMainCheck(unittest.TestCase):
    def test_the_card_reads_nothing_on_the_main_thread(self):
        card = method((NX / 'GameSettings.java').read_text(encoding='utf-8'), 'private static void shaderUpdateCard(')
        run = card.index('UPDATE_CHECK.run(')
        load = card[run:card.index(', () -> !a.isFinishing()', run)]
        self.assertIn('game.exists() && Pack.shaderUpdateAvailable(pack, id)', load, 'the file reads are the worker\'s')
        rest = card[:run] + card[run + len(load):]
        self.assertNotIn('shaderUpdateAvailable(', rest)
        self.assertNotIn('.exists()', rest)
        self.assertIsNone(re.search(r'\bShaderLibs\.', card))
        self.assertIn('Boolean shown = UPDATE.get(key);', card, 'the page shows the last answer at once')
        self.assertLess(card.index('UPDATE_CHECK.run('), card.index('if (shown == null || !shown) return;'), 'and asks again even when it has none')

    def test_a_changed_answer_builds_the_page_once_more(self):
        card = method((NX / 'GameSettings.java').read_text(encoding='utf-8'), 'private static void shaderUpdateCard(')
        self.assertIn('Boolean was = UPDATE.put(key, now);', card)
        self.assertIn('if (now != (was != null && was)) a.gameSettingsAgainFor(id);', card, 'only a change: the same answer does not loop, a first "no" builds nothing')
        main = method((NX / 'MainActivity.java').read_text(encoding='utf-8'), 'void gameSettingsAgainFor(String titleId)')
        self.assertIn('settingsGame != null && settingsGame.titleId.equals(titleId)', main, 'while the page still shows that game')

    def test_off_main_is_the_one_the_ui_uses(self):
        g = (NX / 'GameSettings.java').read_text(encoding='utf-8')
        self.assertIn('new dev.peanuts.ui.OffMain(', g)
        self.assertIn('new android.os.Handler(android.os.Looper.getMainLooper())::post', g, 'the answer comes back on the main thread')
        o = (UI / 'OffMain.java').read_text(encoding='utf-8')
        self.assertIn('public final class OffMain', o)
        self.assertIn('public <T> boolean run(', o)


if __name__ == '__main__':
    unittest.main()
