"""PEANUTS: Blobfish's .hvp archives (hvp.py, shader_split.py hvp_shaders): the entry table and its directories, LZO1X and stored entries, and the SERZ shader packages (.zfx)
whose {code length, control length, code area, control section} records pair vertex i with pixel i. Synthetic files; no game files."""
import io
import os
import struct
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
_had = os.environ.get('DM_GAME'); os.environ['DM_GAME'] = '01007BB017812000'   # shader_split loads a profile at import; other tests expect no default game
import shader_split as ss
import hvp
if _had is None: del os.environ['DM_GAME']
else: os.environ['DM_GAME'] = _had

END = b'\x11\0\0'   # LZO1X's end marker (a far match of distance 0)


def lzo_literals(d):
    """An LZO1X stream that holds d as literals only (as a compressor writes incompressible data), ending on the end marker"""
    if len(d) <= 238: return bytes([17 + len(d)]) + d + END
    rest = len(d) - 18; zeros, last = divmod(rest, 255)
    if not last: zeros, last = zeros - 1, 255
    return b'\0' + b'\0' * zeros + bytes([last]) + d + END


def shader(stage, salt):
    """One record of a .zfx: u32 code length, u32 control length, a graphics code area whose SPH names the stage (1 vertex, 5 pixel), a 0x850-byte control section"""
    code = bytearray(0x100); code[:4] = ss.GFX_MAGIC; struct.pack_into('<I', code, 0x30, 0x0061 | {'vs': 1, 'ps': 5}[stage] << 10); code[0x80] = salt
    ctl = bytearray(0x850); ctl[:4] = ss.CTL_MAGIC; struct.pack_into('<I', ctl, 0x20, 0x850); struct.pack_into('<I', ctl, 0x704, len(code))
    return struct.pack('<II', len(code), len(ctl)) + bytes(code) + bytes(ctl)


def zfx(records):
    """A SERZ package: its header and a parameter block, the records, then the variant tree (here only its 0xff padding)"""
    return b'\x12\0\0\0SERZ' + struct.pack('<I', 6) + b'x.fx\0\0' + b'\0' * 24 + b''.join(records) + b'\xff' * 32 + bytes(12)


def archive(tree):
    """An .hvp of a tree {name: bytes | ('stored', bytes) | {subtree}}: the root is entry 0, a directory's children are consecutive entries"""
    names, entries, data = bytearray(), [], bytearray()

    def name(n):
        off = len(names); names.extend(n.encode() + b'\0'); return off
    entries.append(None)
    todo = [(0, '', tree)]
    while todo:
        i, nm, t = todo.pop(0)
        first = len(entries); entries.extend([None] * len(t))
        entries[i] = [hvp.DIR, 0, 0, name(nm) if i else 0, len(t), first, 0]
        for k, (n, v) in enumerate(t.items()):
            if isinstance(v, dict): todo.append((first + k, n, v)); continue
            stored = isinstance(v, tuple); raw = v[1] if stored else v
            body = raw if stored else lzo_literals(raw)
            entries[first + k] = [hvp.STORED if stored else hvp.LZO, 0, len(raw), name(n), len(data), len(body), 0]; data.extend(body)
    head = 0x14 + len(names) + 4 + hvp.ENTRY * len(entries)
    for e in entries:
        if e[0] != hvp.DIR: e[4] += head
    return (struct.pack('<5I', hvp.VERSION, 0, len(entries), 0x1234, len(names)) + bytes(names) + bytes(4)
            + b''.join(struct.pack('<7I', *e) for e in entries) + bytes(data))


class Lzo1x(unittest.TestCase):
    def test_literals_and_matches(self):
        for n in (1, 3, 4, 18, 19, 238, 239, 273, 274, 1000):
            d = bytes((i * 7) & 0xff for i in range(n))
            self.assertEqual(hvp.lzo1x(lzo_literals(d), n), d)
        self.assertEqual(hvp.lzo1x(bytes([21]) + b'abcd' + b'\x6c\0' + END, 8), b'abcdabcd')   # a near match: length 4, distance 4
        self.assertEqual(hvp.lzo1x(bytes([18]) + b'a' + b'\xc0\0' + END, 8), b'aaaaaaaa')      # a match that overlaps itself: length 7, distance 1

    def test_a_bad_stream_is_refused(self):
        good = lzo_literals(b'hello world')
        for bad, n in ((good[:-1], 11), (good, 12), (good + b'\0', 11), (bytes([18]) + b'a' + b'\xc4\x01' + END, 8)):   # cut, wrong size, bytes after the end, a match before the output
            with self.assertRaises(hvp.Error): hvp.lzo1x(bad, n)


class Archive(unittest.TestCase):
    def test_entries_with_their_paths(self):
        a = archive({'boot.gd': b'extends Node', 'zoe': {'nx': {'a.zfx': b'abc'}, 'raw.bin': ('stored', b'xyz')}})
        es = hvp.entries(a)
        self.assertEqual(sorted(e[0] for e in es), ['boot.gd', 'zoe/nx/a.zfx', 'zoe/raw.bin'])
        self.assertEqual({e[0]: hvp.read(a, e) for e in es}, {'boot.gd': b'extends Node', 'zoe/nx/a.zfx': b'abc', 'zoe/raw.bin': b'xyz'})
        with self.assertRaises(hvp.Error): hvp.entries(a[:-1])                                  # the last entry's bytes run past the file
        with self.assertRaises(hvp.Error): hvp.entries(struct.pack('<I', 0x50000) + a[4:])      # another version

    def scan(self, data):
        with tempfile.TemporaryDirectory() as directory:
            f = Path(directory) / 'boot.hvp'; f.write_bytes(data)
            with redirect_stdout(io.StringIO()) as out: r = ss.scan_file((str(f), f.name))
        return r, out.getvalue()

    def test_scan_pairs_vertex_i_with_pixel_i(self):
        pkg = zfx([shader('vs', 1), shader('vs', 2), shader('ps', 3), shader('ps', 4)])
        (_, keys, pairs, extra), _ = self.scan(archive({'zoe': {'nx': {'flash.zfx': pkg}, 'ps4': {'flash.zfx': b'\x12\0\0\0SERZnot nvn'}}, 'main.gd': b'extends Control'}))
        self.assertEqual(extra, {})
        by = {(v[0].rsplit('#', 1)[1], v[1]): k for k, v in keys.items()}   # (label, stage): vertex i and pixel i share the label var<i>, which var_pairs pairs
        self.assertEqual(sorted(by), [('var0', 'ps'), ('var0', 'vs'), ('var1', 'ps'), ('var1', 'vs')])
        self.assertTrue(all(v[0].startswith('/boot.hvp#HVP/zoe/nx/flash.zfx#ZFX#var') for v in keys.values()))
        self.assertEqual(pairs, {(by['var0', 'vs'], by['var0', 'ps']), (by['var1', 'vs'], by['var1', 'ps'])})

    def test_a_package_with_unmatched_stages_gives_no_pairs(self):
        (_, keys, pairs, _), out = self.scan(archive({'a.zfx': zfx([shader('vs', 1), shader('ps', 2), shader('ps', 3)])}))
        self.assertEqual((len(keys), pairs), (3, set()))
        self.assertFalse(any('#var' in v[0] for v in keys.values()))
        self.assertIn('1 vertex and 2 pixel shaders, unpaired', out)

    def test_a_file_that_only_starts_like_an_hvp_goes_on(self):
        d = struct.pack('<5I', hvp.VERSION, 0, 3, 0, 0x1000) + bytes(16)   # names and table past the end
        (_, keys, pairs, _), _ = self.scan(d)
        self.assertEqual((keys, pairs), ({}, set()))


if __name__ == '__main__': unittest.main()
