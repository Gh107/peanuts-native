"""dm/peanuts/mods/mod_shaders.py: the shaders a files mod brings. Its files are scanned as shader_split.py scans a game's, the keys the game's library has are left out,
and the rest go to vk_android_build.py with a copy of the game's profile whose shader tables are the mod's. A mod with nothing new gets the "none" answer. The build
is stood in for (it needs the translator): it writes a small library of the keys it is given. No game files: a synthetic RomFS, profile and libraries."""
import os
import shutil
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(REPO / 'dm/peanuts/mods'), str(REPO / 'tests'), str(REPO / 'dm/gfx/tools')]
import mod_shaders as ms   # noqa: E402
import test_shader_reuse as tsr   # noqa: E402  (its small libraries, write_lib)

GAME = '0100F00DF00D0001'   # a profile only this test has (DM_GAME as its folder: game.py takes a path as it is)
CTL_MAGIC, GFX_MAGIC = bytes.fromhex('34127698'), bytes.fromhex('78563412')


def sarc(members):   # a SARC of (name, bytes) members (dm/tools/tests/test_split_targeted.py's)
    names = b''.join(n + b'\0' + bytes(-(len(n) + 1) % 4) for n, _ in members)
    sfat = b'SFAT' + struct.pack('<HHI', 0xc, len(members), 0x65)
    data, at, offs = b'', 0, []
    for n, m in members:
        offs.append(at); data += m + bytes(-len(m) % 0x100); at = len(data)
    noff = 0
    for (n, m), o in zip(members, offs):
        sfat += struct.pack('<IIII', 0, 0x01000000 | noff // 4, o, o + len(m)); noff += len(n) + 1 + (-(len(n) + 1) % 4)
    head = 0x14 + len(sfat) + 8 + len(names); doff = (head + 0xff) & ~0xff
    d = b'SARC' + struct.pack('<HHII', 0x14, 0xfeff, doff + len(data), doff) + bytes(4) + sfat + b'SFNT' + struct.pack('<HH', 8, 0) + names
    return d + bytes(doff - len(d)) + data


def stage(sph_type, n):   # (control section, code area) of one stage, n in an instruction word so each n is another shader
    code = bytearray(GFX_MAGIC + bytes(0x2c)); code += struct.pack('<I', sph_type) + bytes(0x4c); code += bytes.fromhex('0f00000000000000') * 7 + struct.pack('<Q', n)
    ctl = bytearray(0x880); ctl[:4] = CTL_MAGIC; struct.pack_into('<I', ctl, 0x20, 0x880); struct.pack_into('<I', ctl, 0x704, len(code))
    return bytes(ctl), bytes(code)


def vs(n): return stage(0x0461, n)
def ps(n): return stage(0x1462, n)


def bnsh(v, p):   # a BNSH of one variation: vertex v, pixel p
    d = bytearray(0x300); d[:8] = b'BNSH\0\0\0\0'; d[0x60:0x64] = b'grsc'
    struct.pack_into('<IQ', d, 0x7c, 1, 0x100); struct.pack_into('<Q', d, 0x110, 0x140)
    for si, desc, (ctl, code) in ((0, 0x200, v), (4, 0x240, p)):
        struct.pack_into('<Q', d, 0x148 + 8 * si, desc)
        at = len(d); d += ctl + code
        struct.pack_into('<QQII', d, desc + 8, at, at + len(ctl), len(code), len(ctl))
    struct.pack_into('<I', d, 0x1c, len(d))
    return bytes(d)


def key(st):   # the shader key: sha256 of control + code, first 8 bytes
    import hashlib
    return hashlib.sha256(st[0] + st[1]).hexdigest()[:16]


def spirv(model, sc, locations):   # a module whose entry point's interface is one float variable of storage class sc at each location
    w, iface, ids = [], [], 3
    for loc in locations:
        w += [4 << 16 | 71, ids, 30, loc]   # OpDecorate Location
        iface.append(ids); ids += 1
    body = [3 << 16 | 22, 1, 32, 4 << 16 | 32, 2, sc, 1] + [x for v in iface for x in (4 << 16 | 59, 2, v, sc)]   # float, pointer, the variables
    ep = [model, ids] + list(struct.unpack('<2I', b'main\0\0\0\0')) + iface
    words = [(len(ep) + 1) << 16 | 15] + ep + w + body
    return struct.pack('<5I', 0x07230203, 0x00010300, 0, ids + 1, 0) + struct.pack(f'<{len(words)}I', *words)


class ModShaders(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix='mod_shaders_')); self.addCleanup(shutil.rmtree, self.tmp, True)
        self.prof = self.tmp / 'profiles' / GAME; self.prof.mkdir(parents=True)
        (self.prof / 'game.tsv').write_text(f'title_id\t{GAME}\nshader_groups\t/Course/=course\nshader_note\tTest shaders\n', encoding='utf-8')
        for t in ms.TABLES + ('vk_delta.tsv', 'shader_seen.tsv'): (self.prof / t).write_text('# the game\'s own\n', encoding='utf-8')
        (self.prof / 'bf_want.tsv').write_text('0000000000000001\n', encoding='utf-8')
        self.rom = self.tmp / 'romfs'
        self.write('Course/A/course_model.szs', sarc([(b'model.bfres', bnsh(vs(1), ps(1)))]))   # a track of the mod's: both new
        self.write('Course/B/course_model.szs', sarc([(b'model.bfres', bnsh(vs(2), ps(2)))]))   # one the game has
        self.write('Course/B/notes.txt', b'no shaders here')
        self.out = self.tmp / 'mod/shaders'
        self.lib_dir = self.out / ('v-' + ms.chain_version())
        env = {'DM_GAME': str(self.prof), 'J': '1', 'TMPDIR': str(self.tmp), 'DMSH_VK_RESULTS': str(self.tmp / 'game-results')}
        p = mock.patch.dict(os.environ, env); p.start(); self.addCleanup(p.stop)
        self.builds = []

    def write(self, rel, data):
        p = self.rom / rel; p.parent.mkdir(parents=True, exist_ok=True); p.write_bytes(data)

    def fake_build(self, argv, env):
        prof = Path(env['DM_GAME'])
        self.builds.append({'argv': argv, 'env': env, 'map': (prof / 'shader_map.tsv').read_text(encoding='utf-8'), 'files': sorted(os.listdir(prof)),
                            'pkg': sorted(os.listdir(argv[2])), 'game_tsv': (prof / 'game.tsv').read_text(encoding='utf-8')})
        tsr.write_lib(Path(argv[3]) / ('v-' + ms.chain_version()) / 'dmsh_vk.lib', [(k, tsr.spirv_of(k)) for k in argv[4:]], 'mod', ms.chain_version(), GAME)
        return 0

    def run_tool(self, game_lib):
        with mock.patch.object(ms, 'run_build', self.fake_build):
            return ms.main([str(self.rom), str(game_lib), str(self.out)])

    def test_new_shaders_only(self):
        game_lib = self.tmp / 'pack/shaders/dmsh_vk.lib'
        tsr.write_lib(game_lib, [(key(vs(2)), tsr.spirv_of('a')), (key(ps(2)), tsr.spirv_of('b')), ('00000000000000aa', tsr.spirv_of('c'))], 'game', ms.chain_version(), GAME)
        self.assertEqual(self.run_tool(game_lib), 0)
        b, = self.builds
        self.assertEqual(b['argv'][:2], ['--target', 'vulkan'])
        self.assertEqual(b['argv'][4:], sorted([key(vs(1)), key(ps(1))]))   # the game's two left out
        self.assertEqual(Path(b['env']['DM_GAME']).name, GAME)   # the profile copy, named as the profile (game.py takes the folder's name as the id)
        self.assertIn('/Course/A/course_model.szs/model.bfres#BNSH', b['map'])   # its tables are the scan's
        self.assertIn('title_id\t' + GAME, b['game_tsv'])
        self.assertIn('bf_want.tsv', b['files'])
        self.assertNotIn('vk_delta.tsv', b['files']); self.assertNotIn('shader_seen.tsv', b['files'])
        self.assertTrue(b['pkg'])
        res = Path(b['env']['DMSH_VK_RESULTS'])
        self.assertNotEqual(res, self.tmp / 'game-results')   # never the game's own build's results
        self.assertEqual(b['env']['DMSH_VK_DELTA_FROM'], '')
        self.assertTrue((self.lib_dir / 'dmsh_vk.lib').is_file())
        self.assertFalse((self.lib_dir / 'none').exists())
        self.assertFalse(res.exists())   # the work folder goes

    def test_nothing_new(self):
        game_lib = self.tmp / 'pack/shaders/dmsh_vk.lib'
        tsr.write_lib(game_lib, [(key(s), tsr.spirv_of(str(i))) for i, s in enumerate((vs(1), ps(1), vs(2), ps(2)))], 'game', ms.chain_version(), GAME)
        (self.lib_dir).mkdir(parents=True); (self.lib_dir / 'dmsh_vk.lib').write_bytes(b'an earlier answer')
        self.assertEqual(self.run_tool(game_lib), 0)
        self.assertEqual(self.builds, [])
        self.assertTrue((self.lib_dir / 'none').is_file())
        self.assertFalse((self.lib_dir / 'dmsh_vk.lib').exists())

    def test_no_game_library(self):   # every shader of the mod is translated
        self.assertEqual(self.run_tool('-'), 0)
        self.assertEqual(len(self.builds[0]['argv'][4:]), 4)

    def test_failed_build_leaves_no_answer(self):
        with mock.patch.object(ms, 'run_build', lambda argv, env: 1):
            self.assertEqual(ms.main([str(self.rom), '-', str(self.out)]), 1)
        self.assertEqual(sorted(os.listdir(self.lib_dir)), [])


class Unpadded(unittest.TestCase):
    def test_inputs_the_game_vertex_shader_does_not_write(self):
        tmp = Path(tempfile.mkdtemp(prefix='mod_shaders_pad_')); self.addCleanup(shutil.rmtree, tmp, True)
        v, p_ok, p_bad = '00000000000000a1', '00000000000000b1', '00000000000000b2'
        tsr.write_lib(tmp / 'game.lib', [(v, spirv(0, 3, [0, 1]))], 'game')   # a vertex module writing locations 0 and 1
        tsr.write_lib(tmp / 'mod.lib', [(p_ok, spirv(4, 1, [1])), (p_bad, spirv(4, 1, [0, 3]))], 'mod')
        got = ms.unpadded(str(tmp / 'game.lib'), str(tmp / 'mod.lib'), {(v, p_ok), (v, p_bad), ('00000000000000a2', p_bad)}, {p_ok, p_bad, '00000000000000a2'})
        self.assertEqual(got, [(v, p_bad, [3])])


if __name__ == '__main__':
    unittest.main()
