"""Frame generation per game (#893): the generator chosen for the game (Off, ZeroFG, LSFG), else Settings', at the start, on the game's page and in the in-game panel."""
from pathlib import Path
import unittest

SRC = Path(__file__).resolve().parents[1] / 'app/src/main/java/dev/peanuts/app'


def read(name):
    return (SRC / name).read_text(encoding='utf-8')


class FrameGenerationPerGame(unittest.TestCase):
    def test_game_value_else_settings(self):
        lsfg = read('Lsfg.java')
        self.assertIn('prefs(c).getInt(Prefs.gameKey(FrameGenChoice.KEY, titleId), choice(c))', lsfg)
        self.assertIn('String k = titleId == null ? FrameGenChoice.KEY : Prefs.gameKey(FrameGenChoice.KEY, titleId);', lsfg)
        self.assertIn('env.addAll(FrameGenChoice.env(choice(c, titleId)));', lsfg, "the start takes the game's value")
        self.assertIn('boolean enabled = on(c, titleId);', lsfg, 'a change in the running game too')
        self.assertIn('String b = backendOf(c, titleId);', lsfg, "and the game's generator")
        for k in ('multiplier', 'target', 'flow'):   # only the choice is per game
            self.assertIn('static int %s(Context c) {' % k, lsfg)

    def test_every_reader_names_the_game(self):
        game = read('GameActivity.java')
        self.assertIn('Lsfg.env(this, id, env);', game)
        self.assertIn('Lsfg.on(this, id)', game)
        self.assertIn('int fgLive = started ? Native.frameGenEnabled() : -1;', game)
        self.assertIn('boolean on = fgLive >= 0 ? fgLive > 0 : Lsfg.on(act, titleId());', game)
        self.assertNotIn('Lsfg.on(this)', game)
        self.assertNotIn('Lsfg.on(act)', game)
        side = read('SidePanel.java')
        self.assertIn('Lsfg.choice(act, g, kinds[i]); Lsfg.push(act, g);', side, "the in-game menu picks the game's own, live")
        self.assertIn('Lsfg.on(act, game())', side)
        main = read('MainActivity.java')
        self.assertIn('Lsfg.choice(this, null, o[w]);', main, "Settings' list keeps the value for every game")
        self.assertIn('FrameGenSheet.show(this, Lsfg.state(this),', main)
        page = read('GameSettings.java')
        self.assertIn('Lsfg.choice(a, g.titleId, v == null ? null : o[v]);', page, "the game page keeps the game's own, Default removes it")
        self.assertIn('.value(Lsfg.summary(a, id))', page)

    def test_reset_forgets_it_and_extra_environment_wins(self):
        keys = read('Prefs.java').split('GAME_SETTINGS')[1].split(';')[0]
        self.assertIn('"fg_choice"', keys, 'Reset to defaults forgets it')
        self.assertIn('"lsfg"', keys, 'and the older switch, if it was never moved')
        game = read('GameActivity.java')
        # the game's Extra environment lines (DM_LSFG=0 / 1) come after the settings' lines, so they still win at its start
        self.assertLess(game.index('String gpuNote = settingsEnv(id, pack, env);'), game.index('env.addAll(user);'))


if __name__ == '__main__':
    unittest.main()
