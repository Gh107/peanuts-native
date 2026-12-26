"""shader archives are decoded one record at a time, with the same offsets and codec fallback."""
import io
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import uepak


def archive(records):
    header = struct.pack('<5I', 2, 0, 0, 0, len(records))
    offset = 0
    entries = bytearray()
    for stored, raw in records:
        entries.extend(struct.pack('<QIIB', offset, len(stored), len(raw), 3))
        offset += len(stored)
    return header + entries + struct.pack('<II', 0, 0) + b''.join(stored for stored, _ in records)


class Decode(unittest.TestCase):
    def test_writes_each_record_before_decoding_the_next(self):
        raws = [b'LSLG-shader-a', b'LSLG-shader-b']
        packed = archive([(b'aa', raws[0]), (b'bbb', raws[1])])
        dest = io.BytesIO()

        def records():
            yield raws[0]
            self.assertTrue(dest.getvalue().endswith(raws[0]))
            yield raws[1]

        uepak.write_decoded_archive(dest, packed, uepak.archive(packed), records())
        self.assertEqual(dest.getvalue(), archive([(r, r) for r in raws]))

    def test_allocation_failure_is_not_an_oodle_request(self):
        try:
            import lz4.block
        except ImportError:
            self.skipTest('no LZ4 module')
        packed = archive([(b'xyz', b'LSLG-shader')])
        meta = uepak.archive(packed)
        with patch.object(lz4.block, 'decompress', side_effect=MemoryError):
            with self.assertRaises(MemoryError):
                uepak.lz4_shaders(packed, meta)
        with patch.object(lz4.block, 'decompress', side_effect=lz4.block.LZ4BlockError):
            self.assertIsNone(uepak.lz4_shaders(packed, meta))


class Pieces(unittest.TestCase):
    """A stored file comes out of the pak in pieces, the same bytes as read whole; job and finish keep the archives and the Oodle results in files"""
    @staticmethod
    def xor(key, data):
        if len(data) % 16: raise ValueError('AES takes whole blocks')
        return bytes(x ^ 0x5a for x in data)

    def pak(self, data, encrypted):
        stored = self.xor(None, data + bytes(-len(data) % 16)) if encrypted else data
        p = object.__new__(uepak.Pak); p.path, p.key, p.f = 'test.pak', b'k', io.BytesIO(bytes(60) + stored)
        e = dict(off=7, raw=len(data), size=len(data), method='', encrypted=encrypted, block_size=0, blocks=[(53, len(data))])
        p.entry = lambda path: e
        return p

    def test_pieces_are_the_whole_file(self):
        for n in (0, 1, 31, 32, 33, 100):
            data = bytes(range(n))
            for encrypted in (0, 1):
                with self.subTest(n=n, encrypted=encrypted), patch.object(uepak, 'aes_decrypt', self.xor):
                    got = list(self.pak(data, encrypted).pieces('a', step=32))
                    self.assertEqual(b''.join(got), data)
                    self.assertLessEqual(max(map(len, got)), 32)
                    self.assertEqual(self.pak(data, encrypted).read('a'), data)

    def test_a_file_past_the_paks_end_gives_no_piece(self):
        p = self.pak(bytes(100), 0); p.f = io.BytesIO(p.f.getvalue()[:-1])
        with self.assertRaisesRegex(ValueError, 'do not lie inside the file'): next(p.pieces('a', step=32))

    def test_job_and_finish(self):
        try: import lz4.block   # noqa: F401  lz4_records tries each compressed shader as LZ4 first
        except ImportError: self.skipTest('lz4 unavailable')
        raws = [b'LSLG' + bytes([i]) * 40 for i in range(3)]
        packed = archive([(b'\x8c\x06one', raws[0]), (raws[1], raws[1]), (b'\x8c\x06three', raws[2])])   # two Oodle streams, one shader stored plain
        with tempfile.TemporaryDirectory() as tmp:
            work, out = os.path.join(tmp, 'work'), os.path.join(tmp, 'out')
            p = self.pak(packed, 0); p.files = {'Content/ShaderArchive-A.ushaderbytecode': 0}
            with patch.object(uepak, 'unreal_paks', lambda *a, **k: [os.path.join(tmp, 'a.pak')]), patch.object(uepak, 'Keys', lambda mains: lambda pak: None), \
                    patch.object(uepak, 'Pak', lambda path, key: p), patch.object(uepak, 'PIECE', 32):
                listing, n = uepak.job(tmp, 'no-main', work)
            self.assertEqual((n, [(x['name'], x['shaders'], x['compressed'], x['compression']) for x in listing]), (2, [('ShaderArchive-A.ushaderbytecode', 3, 2, 'Oodle')]))
            want = struct.pack('<II', uepak.JOB_MAGIC, 2) + b''.join(struct.pack('<II', len(c), 44) + c for c in (b'\x8c\x06one', b'\x8c\x06three'))
            self.assertEqual(Path(work, 'oodle.job').read_bytes(), want)
            self.assertEqual(os.listdir(os.path.join(work, 'archives')), ['ShaderArchive-A.ushaderbytecode'], 'no half-made file stays')
            Path(work, 'oodle.job.out').write_bytes(struct.pack('<II', uepak.OUT_MAGIC, 2) + b''.join(struct.pack('<I', len(r)) + r for r in (raws[0], raws[2])))
            uepak.finish(work, out)
            self.assertEqual(Path(out, 'ShaderArchive-A.ushaderbytecode').read_bytes(), archive([(r, r) for r in raws]))
