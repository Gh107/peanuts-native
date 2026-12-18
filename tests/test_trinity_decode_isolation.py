#!/usr/bin/env python3
"""One Trinity file the game's decoder refuses costs that file, not the range of packs it is in (GitHub issue #462: Pokémon Violet 4.0.0, one 284517 -> 1729136 byte
stream in arc/data.trpfs ended the shader split for its whole range). Synthetic packs, no game data; the decoder is replaced by a function."""
import io
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_damaged_game_files as base
ss = base.ss


def pack_file(files):
    """A one-pack data.trpfs: files = [(compression, raw length, stored bytes)] → (bytes, the pack's offset)"""
    f = base.FB(ss.ONEPACK + b'\0' * 8)
    at = f.put(b'\0' * 4); t, tf = f.table(2); f.link(at, t)
    f.link(tf[0], f.vec_q([0x100 + k for k in range(len(files))]))
    v, refs = f.vec_r(len(files)); f.link(tf[1], v)
    for r, (comp, n, data) in zip(refs, files):
        ft, ff = f.table(5); f.b[ff[1]] = comp & 0xFF; f.u64(ff[3], n); f.link(r, ft)
        f.link(ff[4], f.put(struct.pack('<I', len(data)) + data))
    return bytes(f.b), at


class Isolation(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='trpfs_')
        self.saved = (ss.oodle_ask, ss.scan_blob, ss.oodle_said)
        self.scanned = []
        ss.scan_blob = lambda data, label, out: self.scanned.append((label, bytes(data)))
        ss.oodle_said = lambda: 'x\n[dm] [game] OODLE ERROR : LZ corruption : DecodeOneQuantum fail!\n'

    def tearDown(self):
        ss.oodle_ask, ss.scan_blob, ss.oodle_said = self.saved
        self.tmp.cleanup()

    def run_pack(self, files, ask):
        ss.oodle_ask = ask
        b, at = pack_file(files)
        p = Path(self.tmp.name) / 'data.trpfs'; p.write_bytes(b)
        return ss.trinity_shaders(str(p), 'arc/data.trpfs', [(at, 'arc/a.trpak')], [])

    def test_a_refused_file_is_left_out_and_the_others_are_read(self):
        def ask(comp, n): return (None, False) if comp == b'bad' else (b'D' * n, False)
        files = [(3, 4, b'ok1'), (3, 9, b'bad'), (0, 3, b'abc'), (3, 2, b'ok2')]
        lost = self.run_pack(files, ask)
        self.assertEqual([d for _, d in self.scanned], [b'DDDD', b'abc', b'DD'])
        self.assertEqual(lost[0], 'unreadable'); self.assertEqual(lost[2], 1)
        for w in ('arc/data.trpfs#arc/a.trpak#0000000000000101', "the game's own decoder", '3 → 9 byte stream', 'sha256', 'DecodeOneQuantum'):
            self.assertIn(w, lost[1])

    def test_a_clean_pack_has_no_loss(self):
        self.assertIsNone(self.run_pack([(3, 4, b'ok1'), (0, 3, b'abc')], lambda c, n: (b'D' * n, False)))

    def test_a_host_that_is_gone_ends_the_range(self):
        ss.oodle_said = lambda: 'host output'
        with self.assertRaises(SystemExit) as e: self.run_pack([(3, 4, b'a'), (3, 4, b'b')], lambda c, n: (None, True))
        self.assertIn("the game's own decoder", str(e.exception.code))


class NoCopy(io.FileIO):
    """A file of a direct NSP or XCI as the split sees it (nsp_romfs._NspFile): its descriptor would first be a copy of all of it"""
    copies_on_fileno = True
    def fileno(self): raise AssertionError('a copy of the whole archive was asked for')


class DirectNsp(unittest.TestCase):
    """From a direct NSP or XCI, the Trinity readers take slices of data.trpfs and never its descriptor: each map was a copy of the whole archive (#1821),
    once in trpfs_jobs and once in each of up to 64 range jobs (Pokémon Scarlet). The results are the plain file's"""
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='trpfs_')
        self.saved = (ss.open, ss.oodle_ask, ss.scan_blob)

    def tearDown(self):
        ss.open, ss.oodle_ask, ss.scan_blob = self.saved
        self.tmp.cleanup()

    def direct(self, fn):
        plain = fn()
        ss.open = lambda path, mode='r', *a, **k: io.BufferedReader(NoCopy(path, 'rb')) if mode == 'rb' else self.saved[0](path, mode, *a, **k)
        self.assertEqual(fn(), plain)
        return plain

    def test_the_jobs_read_slices(self):
        fs, fd = Path(self.tmp.name) / 'data.trpfs', Path(self.tmp.name) / 'data.trpfd'
        fs.write_bytes(base.filesystem(base.PACKS)[0]); fd.write_bytes(base.descriptor(base.PACKS))
        jobs, taken = self.direct(lambda: ss.trpfs_jobs([(str(fs), 'arc/data.trpfs')]))
        self.assertEqual(sorted(n for j in jobs for _, n in j[2]), ['arc/a.trpak', 'arc/b.trpak'])

    def test_a_range_reads_slices(self):
        scanned = []
        ss.scan_blob = lambda data, label, out: scanned.append((label, bytes(data)))
        ss.oodle_ask = lambda comp, n: (b'D' * n, False)
        b, at = pack_file([(3, 4, b'ok1'), (0, 3, b'abc')])
        p = Path(self.tmp.name) / 'data.trpfs'; p.write_bytes(b)
        def run():
            scanned.clear()
            lost = ss.trinity_shaders(str(p), 'arc/data.trpfs', [(at, 'arc/a.trpak')], [])
            return lost, list(scanned)
        lost, seen = self.direct(run)
        self.assertIsNone(lost)
        self.assertEqual([d for _, d in seen], [b'DDDD', b'abc'])


if __name__ == '__main__': unittest.main()
