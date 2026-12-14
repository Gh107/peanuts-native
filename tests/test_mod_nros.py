"""PEANUTS: NROs from mods (scripts/pack_android.py --mod-nro, mod_nros / place_nros): the plugins a mod's code loads at run time with nn::ro (Cobalt's,
sd:/engage/mods/<mod>/<name>.nro; Skyline's, romfs/skyline/plugins/) get names of their own, one per SHA-256, and rows in the pack's nro.tsv after the game's
own, which the host's preload_nros reads (name, SHA-256, size). Nothing is rewritten here."""
import hashlib
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / 'dm/tools')); sys.path.insert(0, str(REPO / 'scripts'))
import pack_android   # noqa: E402

TAB = '\t'


def nro(tag):   # the start of an NRO: NRO0 at +0x10, then something of its own
    return b'\0' * 0x10 + b'NRO0' + tag.encode().ljust(0x2c, b'\0')


def row(name, digit):
    return TAB.join([name, digit * 64, '64', 'mod', '/m/a.nro'])


class ModNros(unittest.TestCase):
    def setUp(self):
        self.t = Path(tempfile.mkdtemp(prefix='modnro_'))

    def tearDown(self):
        shutil.rmtree(self.t, ignore_errors=True)

    def write(self, name, data):
        p = self.t / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(data)
        return p

    def test_names_rows_and_what_is_left_out(self):
        a, b = self.write('mods/A/a.nro', nro('a')), self.write('mods/B/b.nro', nro('b'))
        same = self.write('mods/C/a-again.nro', nro('a'))   # the same plugin in two mods: once
        text = self.write('mods/D/readme.nro', b'not one')
        got, rows = pack_android.mod_nros([a, b, same, text])
        self.assertEqual(got, {'mnro0': a, 'mnro1': b})
        self.assertEqual([r.split(TAB)[:3] for r in rows],
                         [['mnro0', hashlib.sha256(nro('a')).hexdigest(), str(len(nro('a')))],
                          ['mnro1', hashlib.sha256(nro('b')).hexdigest(), str(len(nro('b')))]])

    def test_rows_follow_the_games_own(self):
        coll, out = self.t / 'coll', self.t / 'out'
        coll.mkdir(); out.mkdir()
        (coll / 'nro.tsv').write_text('# name\tsha256\tsize\tnrr\twhere\n' + TAB.join(['nro0', '0' * 64, '64', 'x.nrr', 'data.arc']) + '\n', encoding='utf-8')
        pack_android.place_nros(coll, out, [row('mnro0', '1')])
        lines = (out / 'nro.tsv').read_text(encoding='utf-8').splitlines()
        self.assertEqual([line.split(TAB)[0] for line in lines], ['# name', 'nro0', 'mnro0'])

    def test_a_game_without_nros_gets_a_table_of_the_mods_alone(self):
        out = self.t / 'out'
        out.mkdir()
        pack_android.place_nros(None, out, [row('mnro0', '1')])
        self.assertEqual((out / 'nro.tsv').read_text(encoding='utf-8'), '# name\tsha256\tsize\tnrr\twhere\n' + row('mnro0', '1') + '\n')

    def test_no_nros_at_all_leaves_no_table(self):
        out = self.t / 'out'
        out.mkdir()
        (out / 'nro.tsv').write_text('old', encoding='utf-8')
        pack_android.place_nros(None, out)
        self.assertFalse((out / 'nro.tsv').exists())


if __name__ == '__main__':
    unittest.main()
