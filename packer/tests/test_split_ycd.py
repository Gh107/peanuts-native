"""PEANUTS: Yacht Club Games' YCD containers (ycd.py, shader_split.py ycd_shaders): a .pak.yc member table, its {control length, code length, control, code} shader members,
and the programs its shader.db names (the vertex / pixel pairs). Synthetic files; no game files."""
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
_had = os.environ.get('DM_GAME'); os.environ['DM_GAME'] = '01007BB017812000'   # shader_split loads a profile at import; other tests expect no default game
import shader_split as ss
import ycd
if _had is None: del os.environ['DM_GAME']
else: os.environ['DM_GAME'] = _had


def shader(stage, salt):
    """A shader member: u32 control length, u32 code length, a 0x880-byte control section, a graphics code area whose SPH names the stage (1 vertex, 5 pixel)"""
    code = bytearray(0x100); code[:4] = ss.GFX_MAGIC; struct.pack_into('<I', code, 0x30, 0x0061 | {'vs': 1, 'ps': 5}[stage] << 10); code[0x80] = salt
    ctl = bytearray(0x880); ctl[:4] = ss.CTL_MAGIC; struct.pack_into('<I', ctl, 0x20, 0x880); struct.pack_into('<I', ctl, 0x704, len(code))
    return struct.pack('<II', len(ctl), len(code)) + bytes(ctl) + bytes(code)


def shader_db(variants, programs):
    """A shader.db: variants = names; programs = [(program variant, vertex variant, pixel variant)] by index; every other variant is not shipped (group hash 0)"""
    strings, offs = bytearray(), []
    for n in variants: offs.append(len(strings)); strings += bytes([len(n)]) + n.encode() + b'\0'
    prog = {p: (v, f) for p, v, f in programs}
    recs = b''.join(struct.pack('<IIIHH', offs[i], 0x1234 if i in prog else 0, i, *(prog.get(i, (0xffff, 0xffff)))) for i in range(len(variants)))
    vo = 0x20; so = vo + len(recs); se = so + len(strings)
    return struct.pack('<8I', ycd.DB_MAGIC, 0, len(variants), 0x20, vo, so, se, se) + recs + bytes(strings)


def pak(members):
    """A .pak.yc of [(name, bytes)]: the 0xc0 header, the member table, its names, then each member at 0x40 alignment; references are {u32 0x10, u32 offset from the reference}"""
    n = len(members); tab = 0xd0; names = tab + n * 0x20
    strings, noff = bytearray(), []
    for nm, _ in members: noff.append(names + len(strings)); strings += nm.encode() + b'\0'
    end = names + len(strings)
    data, doff, pos = bytearray(), [], (end + 0x3f) & ~0x3f
    for _, m in members:
        doff.append(pos); data += bytes(pos - end - len(data)) + m; pos = (pos + len(m) + 0x3f) & ~0x3f
    body = bytearray(struct.pack('<IIII', n * 0x10, n * 4, 0x10, tab - 0xc8))
    for i, (nm, m) in enumerate(members):
        e = tab + i * 0x20
        body += struct.pack('<IIIIIIII', 0, len(nm), 0x10, noff[i] - (e + 8), len(m), 0x40, 0x10, doff[i] - (e + 24))
    out = bytearray(0xc0); out[:4] = ycd.YCD; struct.pack_into('<II', out, 4, 8, 0xc0); struct.pack_into('<I', out, 0x24, 2)
    out += body + strings + data
    struct.pack_into('<5Q', out, 0x28, 0xc0, end, len(out), len(out), 8)
    return bytes(out)


class Ycd(unittest.TestCase):
    def test_member_table(self):
        p = pak([('a/x.bin', b'12345'), ('b.txt', b'hi')])
        self.assertEqual([(n, l) for n, _, l in ycd.pak_entries(p, len(p))], [('a/x.bin', 5), ('b.txt', 2)])
        with self.assertRaises(ycd.Error): ycd.pak_entries(p, len(p) + 1)   # the header's length is not the file's
        with self.assertRaises(ycd.Error): ycd.pak_entries(p[:0x40] + bytes(8) + p[0x48:], len(p))   # a "decoded length" that differs: compressed, not read

    def test_scan_takes_the_shaders_and_the_programs_pairs(self):
        db = shader_db(['clear', 'f', 'f_CLIP', 'f_CLIP_INVERSE', 'f_X'], [(1, 1, 1), (2, 3, 2), (3, 3, 2)])   # f_CLIP takes the f_CLIP_INVERSE vertex shader
        p = pak([('shaders/f.vert.bin', shader('vs', 1)), ('shaders/f.frag.bin', shader('ps', 2)), ('shaders/f_CLIP_INVERSE.vert.bin', shader('vs', 3)),
                 ('shaders/f_CLIP.frag.bin', shader('ps', 4)), ('shaders/f.frag.meta', b'meta'), ('shaders/shader.db', db)])
        with tempfile.TemporaryDirectory() as directory:
            f = Path(directory) / 'shaders.pak.yc'; f.write_bytes(p)
            _, keys, pairs, extra = ss.scan_file((str(f), f.name))
        self.assertEqual(extra, {})
        by = {v[0].rsplit('/', 1)[1]: k for k, v in keys.items()}
        self.assertEqual(sorted(by), ['f.frag.bin', 'f.vert.bin', 'f_CLIP.frag.bin', 'f_CLIP_INVERSE.vert.bin'])
        self.assertEqual({keys[by['f.vert.bin']][1], keys[by['f_CLIP.frag.bin']][1]}, {'vs', 'ps'})
        self.assertEqual(pairs, {(by['f.vert.bin'], by['f.frag.bin']), (by['f_CLIP_INVERSE.vert.bin'], by['f_CLIP.frag.bin'])})

    def test_a_ycd_file_that_is_no_member_table_goes_on(self):
        d = bytearray(0xc0 + 0x40); d[:4] = ycd.YCD; struct.pack_into('<II', d, 4, 8, 0xc0); struct.pack_into('<5Q', d, 0x28, 0xc0, len(d), len(d), len(d), 8)
        with tempfile.TemporaryDirectory() as directory:
            f = Path(directory) / 'x.sndbnk.yc'; f.write_bytes(bytes(d))
            self.assertIsNone(ss.ycd_pak_table(str(f)))
            _, keys, pairs, _ = ss.scan_file((str(f), f.name))
        self.assertEqual((keys, pairs), ({}, set()))


if __name__ == '__main__': unittest.main()
