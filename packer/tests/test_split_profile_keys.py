"""shader_split.py loads a profile without shader_groups (issue #1388): the key is optional and every source is then in the group "other". Hades' profile (and
Balatro's, both Super Mario Galaxy games', Digimon Story Cyber Sleuth's) has none, and the split stopped with a KeyError at its import, before reading any file,
so those games did not build on the phone. No game files: a synthetic profile through DM_GAMES_DIR, and the real profiles that lack the key."""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PROBE = ("import json, sys; sys.path.insert(0, 'packer'); import shader_split as s; "
         "print(json.dumps({'groups': s.GROUPS, 'note': s.NOTE, 'romfs': s.group('romfs/Data/a.bin'), 'main': s.group('main')}))")


def probe(game, games_dir=None):
    env = dict(os.environ, DM_GAME=game)
    if games_dir: env['DM_GAMES_DIR'] = str(games_dir)
    r = subprocess.run([sys.executable, '-c', PROBE], cwd=REPO, env=env, capture_output=True, text=True)
    return r.returncode, (json.loads(r.stdout) if r.returncode == 0 else r.stderr)


class ShaderGroupsOptional(unittest.TestCase):
    def profile(self, d, tid, extra=''):
        p = Path(d) / tid; p.mkdir()
        (p / 'game.tsv').write_text(f'title_id\t{tid}\nname\tFixture\nshader_note\tno NVN shaders: a fixture\nshader_versions\tv0\n{extra}', encoding='utf-8')

    def test_without_shader_groups(self):
        with tempfile.TemporaryDirectory() as d:
            self.profile(d, '0100000000F1A000')
            rc, out = probe('0100000000F1A000', d)
            self.assertEqual(rc, 0, out)
            self.assertEqual(out['groups'], [])
            self.assertEqual((out['romfs'], out['main']), ('other', 'main'))

    def test_with_shader_groups(self):   # as before: the first rule whose text is in the label names the group
        with tempfile.TemporaryDirectory() as d:
            self.profile(d, '0100000000F1B000', 'shader_groups\tData/=engine Assets/=assets\n')
            rc, out = probe('0100000000F1B000', d)
            self.assertEqual(rc, 0, out)
            self.assertEqual(out['groups'], [['Data/', 'engine'], ['Assets/', 'assets']])
            self.assertEqual(out['romfs'], 'engine')

    def test_shipped_profiles_without_the_key(self):
        games = REPO / 'games'
        lacking = sorted(p.parent.name for p in games.glob('*/game.tsv') if not any(l.startswith('shader_groups\t') for l in p.read_text(encoding='utf-8').splitlines()))
        self.assertIn('0100535012974000', lacking, 'Hades has no shader_groups row')
        for tid in lacking:
            rc, out = probe(tid)
            self.assertEqual(rc, 0, f'{tid}: {out}')
            self.assertEqual(out['romfs'], 'other', tid)


if __name__ == '__main__':
    unittest.main()
