# SPDX-License-Identifier: GPL-3.0-only
"""shader_split: the shaders of a decoded Unreal shader code archive are read through a map of the file (ue_entries), so only their places are held until the package is
written; the entries, the tables and the package are those of an archive read whole. Synthetic archives, no game files."""
import contextlib
import io
import os
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'packer'))
_had = os.environ.get('DM_GAME'); os.environ['DM_GAME'] = '010029B0118E8000'   # shader_split loads a profile at import; other tests expect no default game
import shader_split as ss
if _had is None: del os.environ['DM_GAME']
else: os.environ['DM_GAME'] = _had


def shader(tag, n, pad=0):
    """(LSLG record, archive frequency) of one shader; n makes its code its own"""
    ctl = bytearray(0x880); ctl[:4] = ss.CTL_MAGIC; struct.pack_into('<I', ctl, 0x20, 0x880)
    if tag == b'SC': code = ss.CS_MAGIC + bytes(0x4c) + struct.pack('<Q', n); struct.pack_into('<4I', ctl, 0x748, 8, 8, 1, 20)
    else: code = ss.GFX_MAGIC + bytes(0x2c) + struct.pack('<I', 0x0461 if tag == b'SV' else 0x1462) + bytes(0x4c) + struct.pack('<Q', n)
    code += bytes(pad); struct.pack_into('<I', ctl, 0x704, len(code))
    return b'LSLG' + tag + b'\0name\0' + struct.pack('<I', len(code)) + code + struct.pack('<I', len(ctl)) + ctl + bytes(24), {b'SV': 0, b'SP': 3, b'SC': 5}[tag]


def archive(shaders):
    entries, off = b'', 0
    for s, fr in shaders: entries += struct.pack('<QIIB', off, len(s), len(s), fr); off += len(s)
    return struct.pack('<5I', 2, 0, 0, 0, len(shaders)) + entries + struct.pack('<II', 0, 0) + b''.join(s for s, _ in shaders)


class Mapped(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp()); self.addCleanup(lambda: __import__('shutil').rmtree(self.tmp))
        self.data = archive([shader(b'SV', 1), shader(b'SP', 2, 0x31), shader(b'SC', 3), shader(b'SP', 2, 0x31), shader(b'SP', 4)])   # the fourth: a copy of the second
        self.path = self.tmp / 'ShaderArchive-Game.ushaderbytecode'; self.path.write_bytes(self.data)

    def whole(self): return ss.last_entries(ss.ue_shaders(self.data, '/ue_shaders/a'))

    def outputs(self, entries, name):
        out = self.tmp / name
        with contextlib.redirect_stdout(io.StringIO()):
            t = ss.split_tables([('main', entries, set(), {})], [], [], [], 1, None, {}, ss.ScanCache(None))
            ss.write_outputs(t, str(out / 'pkg'), *(str(out / f) for f in ('map', 'facts', 'pairs', 'pso')))
        return {p.relative_to(out).as_posix(): p.read_bytes() for p in out.rglob('*') if p.is_file()}

    def test_same_entries_and_outputs(self):
        got, want = ss.ue_entries(str(self.path), '/ue_shaders/a'), self.whole()
        self.assertEqual(got, want)
        self.assertEqual(list(got), list(want), 'the same order')
        self.assertEqual(len(got), 4)
        a, b = self.outputs(got, 'mapped'), self.outputs(want, 'whole')
        self.assertEqual(a, b)
        self.assertEqual(sum(len(v) for k, v in a.items() if k.startswith('pkg/')), sum(0x38 + len(v[2]) + len(v[3]) for v in want.values()))
        del got   # the map goes with its last view (Windows cannot delete a mapped file)

    def test_holds_views_not_copies(self):
        got = ss.ue_entries(str(self.path), '/ue_shaders/a')
        for e in got.values(): self.assertEqual((type(e[2]), type(e[3])), (memoryview, memoryview))
        del e, got

    def test_unselected_shader_keeps_no_view(self):
        keys = sorted(self.whole())
        with mock.patch.object(ss, 'KEEP', set(keys[:1])):
            got, want = ss.ue_entries(str(self.path), '/ue_shaders/a'), self.whole()
        self.assertEqual(got, want)
        for k in keys[1:]: self.assertEqual((type(got[k][3]), got[k][4][2]), (bytes, False))
        del got

    def test_the_split_program(self):
        """The program with a folder of decoded archives (DM_UE_SHADERS), two of them sharing a shader: every shader once, its bytes in the package"""
        game, build = '0100F00DF00D0000', bytes(range(0x10, 0x20))   # a profile only this test has (DM_GAMES_DIR)
        prof = self.tmp / 'profiles' / game; prof.mkdir(parents=True)
        (prof / 'game.tsv').write_text(f'title_id\t{game}\nbuild\tv0\t1.0.0\tmain={build.hex()}\nshader_groups\tShaderArchive-=game\nshader_note\tTest shaders\n')
        (self.tmp / 'romfs').mkdir(); (self.tmp / 'romfs/a.txt').write_bytes(b'no shader'); (self.tmp / 'exefs').mkdir()
        (self.tmp / 'exefs/main').write_bytes(b'NSO0' + bytes(0x3c) + build + bytes(0x100 - 0x50))
        ue = self.tmp / 'ue'; ue.mkdir()
        (ue / 'ShaderArchive-A.ushaderbytecode').write_bytes(self.data)
        (ue / 'ShaderArchive-B.ushaderbytecode').write_bytes(archive([shader(b'SP', 4), shader(b'SP', 5)]))
        env = {k: v for k, v in os.environ.items() if not k.startswith('DM_')}
        env.update(DM_GAME=game, DM_GAMES_DIR=str(self.tmp / 'profiles'), DM_UE_SHADERS=str(ue), J='1', PYTHONUTF8='1')
        out = self.tmp / 'out'
        r = subprocess.run([sys.executable, REPO / 'packer/shader_split.py', self.tmp / 'romfs', self.tmp / 'exefs/main', out / 'pkg', *[out / f for f in ('map', 'facts', 'pairs', 'pso')]],
                           capture_output=True, text=True, encoding='utf-8', env=env)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        rows = [ln.split('\t') for ln in (out / 'map').read_text(encoding='utf-8').splitlines() if '.bin\t' in ln]
        self.assertEqual(sorted(c[4] for c in rows), ['/ue_shaders/ShaderArchive-A.ushaderbytecode#UE0', '/ue_shaders/ShaderArchive-A.ushaderbytecode#UE2',
                                                      '/ue_shaders/ShaderArchive-A.ushaderbytecode#UE3', '/ue_shaders/ShaderArchive-B.ushaderbytecode#UE0',
                                                      '/ue_shaders/ShaderArchive-B.ushaderbytecode#UE1'], 'the last copy of each key names its source')
        pkg = b''.join(p.read_bytes() for p in (out / 'pkg').glob('*.bin'))
        self.assertEqual(pkg.count(b'BTCDBTCD'), 5)
        for rec, _ in (shader(b'SV', 1), shader(b'SP', 2, 0x31), shader(b'SC', 3), shader(b'SP', 4), shader(b'SP', 5)):
            _, ctl, code = ss.uepak.lslg(rec); self.assertIn(code + ctl, pkg)


if __name__ == '__main__':
    unittest.main()
