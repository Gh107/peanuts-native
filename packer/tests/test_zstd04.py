#!/usr/bin/env python3
"""packer/zstd04.py (zstd v0.4 frames) and formats/ssr_vfs3_v1.py (Level-5 VFS3 version 1). No game data: the frames are made here by a small encoder of the
format's parts (raw blocks, raw / repeated / Huffman literals, FSE and one-symbol code tables), the archive from them."""
import io, random, struct, sys, unittest
from pathlib import Path
from unittest import mock

TOOLS = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(TOOLS), str(TOOLS / 'formats')]
import zstd04, ssr_vfs3_v1 as v1


def bits(parts):
    """a bit stream from (value, bits), the first one read first: written from the end back, closed by the end mark"""
    v = n = 0
    for x, k in reversed(parts): v |= x << n; n += k
    v |= 1 << n
    return v.to_bytes(n // 8 + 1, 'little')


def block(kind, body): return bytes([kind << 6 | len(body) >> 16, len(body) >> 8 & 255, len(body) & 255]) + body
def frame(*blocks): return zstd04.MAGIC + b'\x05' + b''.join(blocks) + b'\xc0\0\0'
def raw_literals(b): return (len(b) << 2 | 1).to_bytes(3, 'little') + b


def ncount(counts, log):
    """an FSE table header"""
    out = [(log - 5, 4)]; remaining, threshold, nb, k = (1 << log) + 1, 1 << log, log + 1, 0
    while remaining > 1:
        c = counts[k] + 1; most = 2 * threshold - 1 - remaining
        if c < most: out.append((c, nb - 1))
        else: out.append((c + most if c >= threshold else c, nb))
        remaining -= abs(counts[k]); k += 1
        if c == 1:
            z = 0
            while counts[k + z] == 0: z += 1
            k += z; out += [(3, 2)] * (z // 3) + [(z % 3, 2)]
        while remaining < threshold: nb -= 1; threshold >>= 1
    v = n = 0
    for x, w in out: v |= x << n; n += w
    return v.to_bytes(max(4, (n + 7) // 8), 'little'), (n + 7) // 8


def path(table, symbols):
    """the states that give the symbols → (first state, the bits read after each symbol)"""
    state, out = next(i for i, e in enumerate(table) if e[0] == symbols[-1]), [(0, table[next(i for i, e in enumerate(table) if e[0] == symbols[-1])][1])]
    for s in reversed(symbols[:-1]):
        at = next(i for i, (x, nb, base) in enumerate(table) if x == s and base <= state < base + (1 << nb))
        out.append((state - table[at][2], table[at][1])); state = at
    return state, out[::-1]


def sequences(seqs, tables, more=b''):
    """a block's sequence part: seqs of (length code, offset code, offset bits, match code); tables: three of ('rle', symbol) / ('raw', bits) / ('fse', counts, log)"""
    kinds, heads, dec, logs = [], b'', [], []
    for t in tables:
        if t[0] == 'rle': kinds.append(2); heads += bytes([t[1]]); dec.append([(t[1], 0, 0)]); logs.append(0)
        elif t[0] == 'raw': kinds.append(1); dec.append([(s, t[1], 0) for s in range(1 << t[1])]); logs.append(t[1])
        else:
            h, n = ncount(t[1], t[2]); kinds.append(0); heads += h[:n]; dec.append(zstd04._fse(t[1], t[2])); logs.append(t[2])
    ll, of, ml = (path(d, [s[k] for s in seqs]) for d, k in zip(dec, (0, 1, 3)))
    parts = [(p[0], log) for p, log in zip((ll, of, ml), logs)]
    for k, s in enumerate(seqs): parts += [ll[1][k], of[1][k], (s[2], max(s[1] - 1, 0)), ml[1][k]]
    f = kinds[0] << 6 | kinds[1] << 4 | kinds[2] << 2 | len(more) >> 8
    return struct.pack('<HBB', len(seqs), f, len(more) & 255) + more + heads + bits(parts)


class Zstd04(unittest.TestCase):
    def test_raw_blocks(self):
        self.assertEqual(zstd04.decompress(frame(block(1, b'hello '), block(1, b'world'))), b'hello world')

    def test_one_sequence_and_the_rest_of_the_literals(self):   # 5 literals, a match of 4 + 2 bytes 3 back, then 'xyz01'
        b = frame(block(0, raw_literals(b'abcdexyz01') + sequences([(5, 2, 1, 2)], (('rle', 5), ('rle', 2), ('rle', 2)))))
        self.assertEqual(zstd04.decompress(b), b'abcde' + b'cdecde' + b'xyz01')

    def test_repeated_offsets_and_raw_tables(self):   # code 0 repeats the last offset, or with no literals the one before it
        s = [(6, 3, 1, 0), (2, 0, 0, 1), (1, 2, 0, 0), (0, 0, 0, 3)]
        b = zstd04.decompress(frame(block(0, raw_literals(b'abcdefGHijkl') + sequences(s, (('raw', 6), ('raw', 5), ('raw', 7))))))
        out = bytearray(); lit = b'abcdefGHijkl'; lp = 0
        for ll, off, ml in ((6, 5, 4), (2, 5, 5), (1, 2, 4), (0, 5, 7)):
            out += lit[lp:lp + ll]; lp += ll
            for _ in range(ml): out.append(out[-off])
        self.assertEqual(b, bytes(out + lit[lp:]))

    def test_lengths_past_their_codes(self):
        lit = bytes(range(200)) + b'end..'
        b = frame(block(0, raw_literals(lit) + sequences([(63, 8, 72, 127)], (('rle', 63), ('rle', 8), ('rle', 127)), bytes([137, 255]) + (1000).to_bytes(3, 'little'))))
        want = bytearray(lit[:200])
        for _ in range(1004): want.append(want[-200])
        self.assertEqual(zstd04.decompress(b), bytes(want) + b'end..')

    def test_fse_tables(self):
        rnd = random.Random(1); s = [(rnd.choice((8, 1, 2, 5)), rnd.choice((2, 3)), 0, rnd.choice((0, 1, 4))) for _ in range(200)]; s[0] = (8, 2, 0, 0)
        ll = [0, 10, 12, 0, 0, 5, 0, 0, 5]; of = [0, 0, 20, 12]; ml = [16, 15, 0, 0, -1]   # 32 each: a run of zeros, a count of 'less than one'
        s = [(a, b, c, d if d != 4 or k < 1 else 1) for k, (a, b, c, d) in enumerate(s)]
        n = sum(x[0] for x in s); lit = bytes(rnd.randrange(256) for _ in range(n + 9)); out = bytearray(); lp = 0
        for a, o, x, m in s:
            out += lit[lp:lp + a]; lp += a
            for _ in range(m + 4): out.append(out[-(1 << o - 1)])
        self.assertEqual(zstd04.decompress(frame(block(0, raw_literals(lit) + sequences(s, (('fse', ll, 5), ('fse', of, 5), ('fse', ml, 5)))))), bytes(out + lit[lp:]))

    def test_huffman_literals(self):   # weights 4-bit each in the header, the last one implied: a, b of 2 bits, c of 1
        w = [0] * 97 + [1, 1]; head = bytes([127 + 99]) + bytes(w[k] << 4 | (w[k + 1] if k + 1 < 99 else 0) for k in range(0, 99, 2))
        code = {97: (0, 2), 98: (1, 2), 99: (1, 1)}; rnd = random.Random(2)
        text = bytes(rnd.choice(b'abcc') for _ in range(4000)); part = 1000
        streams = [bits([code[c] for c in text[k:k + part]]) for k in range(0, 4000, part)]
        body = head + struct.pack('<3H', *(len(x) for x in streams[:3])) + b''.join(streams)
        lit = (len(text) << 2 | len(body) << 21).to_bytes(5, 'little') + body
        b = zstd04.decompress(frame(block(0, lit + sequences([(4, 1, 0, 0)], (('rle', 4), ('rle', 1), ('rle', 0))))))
        self.assertEqual(b, text[:4] + text[3:4] * 4 + text[4:])

    def test_repeated_literal_and_a_long_overlap(self):
        lit = (300 << 2 | 2).to_bytes(3, 'little') + b'z'
        self.assertEqual(zstd04.decompress(frame(block(0, lit + sequences([(9, 1, 0, 100)], (('rle', 9), ('rle', 1), ('rle', 100)))))), b'z' * 404)

    def test_damage_is_an_error(self):
        good = frame(block(1, b'0123456789'), block(0, raw_literals(b'abcdexyz01') + sequences([(5, 2, 1, 2)], (('rle', 5), ('rle', 2), ('rle', 2)))))
        want = zstd04.decompress(good); rnd = random.Random(3)
        for bad in (b'', good[:-1], good + b'\0', b'\x25' + good[1:], good[:4] + b'\x15' + good[5:]):
            self.assertRaises(zstd04.Error, zstd04.decompress, bad)
        self.assertRaises(zstd04.Error, zstd04.decompress, good, len(want) - 1)
        for k in range(3000):
            b = bytearray(good)
            for _ in range(rnd.randint(1, 4)): b[rnd.randrange(len(b))] = rnd.randrange(256)
            try: zstd04.decompress(bytes(b[:rnd.randrange(len(b)) + 1]) if k % 3 == 0 else bytes(b), 1 << 16)
            except zstd04.Error: pass   # and nothing else


class Split:
    @staticmethod
    def red(m): raise SystemExit(m)


def archive(files, dirs=2):
    """files: (path, directory, data) → a version 1 archive"""
    d = b''.join(struct.pack('<IIiII', k, 0xFFFFFFFF if not k else 0, -1, 0, len(files)) for k in range(dirs)); body, table = b'', b''
    for k, (p, at, data) in enumerate(files):
        m = struct.pack('<I', len(data)) + frame(block(1, data)); table += struct.pack('<6I', v1.name_id(p), k, 3, at, len(body), len(m)); body += m
    return b'VFS3' + struct.pack('<3I', 1, dirs, 0) + d + table + struct.pack('<I', 20 + len(d) + len(table) + len(body)) + body


class Vfs3V1(unittest.TestCase):
    FILES = [('data/other.bin', 0, b'not this one'), (v1.KNOWN[0], 1, b'PACK one'), ('data/shader/a name of another version.pac', 1, b'PACK two')]

    def test_the_folder_of_a_known_name(self):
        self.assertEqual(list(v1.members(Split, io.BytesIO(archive(self.FILES)), 'data.vfs')), [(1, b'PACK one'), (2, b'PACK two')])

    def test_an_archive_without_shaders(self):
        self.assertEqual(list(v1.members(Split, io.BytesIO(archive(self.FILES[:1])), 'data.vfs')), [])

    def test_an_archive_with_other_names_is_given_back(self):   # shader_readers.py then lets the split scan the file whole
        class Ss(Split):
            asked = []
            @staticmethod
            def open(path, mode): return io.BytesIO(path)
            @classmethod
            def glslc_shaders(cls, data, name, need): cls.asked.append(name); return []
            uniq_keys = var_pairs = staticmethod(lambda found: len(found))
        self.assertIsNone(v1.scan(Ss, archive(self.FILES[:1]), 'x.vfs', b'', (), [], {}))
        self.assertEqual(Ss.asked, [])
        self.assertEqual(v1.scan(Ss, archive(self.FILES), 'data.vfs', b'', (), [], {}), ('data.vfs', 0, 0, {}))
        self.assertEqual(Ss.asked, ['/data.vfs/1', '/data.vfs/2'])

    def test_name_id(self):
        self.assertEqual(v1.name_id('a'), ((5381 * 33 + ord('/')) * 33 + ord('a')) | 0x40000000)
        self.assertEqual([v1.name_id(p) for p in v1.KNOWN[:2]], [0x43905de5, 0x7c4b1309])   # as in the game's table
        self.assertEqual(v1.name_id('data/Shader/A.pac'), v1.name_id('data/shader/a.pac'))

    @staticmethod
    def repeated(rows):
        """FILES with the row of its last member written `rows` times, all naming the same bytes"""
        b = archive(Vfs3V1.FILES); at = 16 + 20 * 2; row = b[at + 48:at + 72]; d = bytearray(b[:at])
        for k in range(2): struct.pack_into('<I', d, 16 + 20 * k + 16, 2 + rows)
        return bytes(d) + b[at:at + 48] + row * rows + b[at + 72:]

    def test_repeated_rows_share_one_budget(self):   # each row is small, what they give together is not
        cost = sum(struct.unpack_from('<I', archive(self.FILES), 16 + 40 + 24 * k + 20)[0] + 8 for k in (1, 2)); again = cost // 2
        with mock.patch.object(v1, 'TOTAL_MAX', cost + 9 * again):
            self.assertEqual([d for _, d in v1.members(Split, io.BytesIO(self.repeated(10)), 'data.vfs')], [b'PACK one'] + [b'PACK two'] * 10)
            got = []
            with self.assertRaisesRegex(SystemExit, 'together'):
                for _, d in v1.members(Split, io.BytesIO(self.repeated(100_000)), 'data.vfs'): got.append(d)
            self.assertEqual(len(got), 11)   # stopped at the budget, not at the end of the table

    def test_the_file_table_is_read_in_parts(self):
        class File(io.BytesIO):
            most = 0
            def read(self, n=-1): self.most = max(self.most, n if n >= 0 else 1 << 62); return super().read(n)
        f = File(self.repeated(3 * v1.ROWS + 5))
        self.assertEqual(sum(1 for _ in v1.members(Split, f, 'data.vfs')), 3 * v1.ROWS + 6)   # a member is read between two parts of the table
        self.assertEqual(f.most, 24 * v1.ROWS)
        b = bytearray(archive(self.FILES)); struct.pack_into('<I', b, 16 + 20 + 16, v1.FILES_MAX + 1)
        with self.assertRaisesRegex(SystemExit, 'files'): list(v1.members(Split, io.BytesIO(bytes(b)), 'data.vfs'))

    def test_a_known_name_in_many_directories_stops(self):
        with self.assertRaisesRegex(SystemExit, 'several directories'):
            list(v1.members(Split, io.BytesIO(archive([(v1.KNOWN[0], k, b'PACK') for k in range(9)], 9)), 'data.vfs'))

    def test_damage_stops(self):
        b = archive(self.FILES)
        for bad in (b[:-9], b[:40], b[:20], b[:8] + bytes(4) + b[12:], b.replace(b'PACK two' + b'\xc0', b'PACK two' + b'\x80')):
            with self.assertRaises(SystemExit): list(v1.members(Split, io.BytesIO(bad), 'data.vfs'))


if __name__ == '__main__': unittest.main()
