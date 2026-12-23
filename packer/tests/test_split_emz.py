"""shader_split: Dimps' EMZ files (Dragon Ball Xenoverse 2): '#EMZ', u32 CRC32 and u32 length of the data, u32 stream offset, one raw deflate stream. Synthetic bytes only."""
import contextlib
import io
import struct
import tempfile
import unittest
import zlib
from pathlib import Path

from test_split_gzip import archive, fz, ss


def emz(b, crc=None, size=None):
    c = zlib.compressobj(wbits=-15)
    return ss.EMZ + struct.pack('<III', zlib.crc32(b) if crc is None else crc, len(b) if size is None else size, 0x10) + c.compress(b) + c.flush()


class Emz(unittest.TestCase):
    def loose(self, data, name='data/shader/a.emz'):
        with tempfile.TemporaryDirectory() as t, contextlib.redirect_stdout(io.StringIO()) as log:
            path = Path(t) / 'source'; path.write_bytes(data)
            return ss.scan_file((str(path), name)), log.getvalue()

    def blob(self, data):
        out = ss.Shaders(); ss.scan_blob(data, '/data.cpk/a.emz', out)
        return ss.uniq_keys(out)

    def test_a_loose_file_and_an_archive_entry_give_the_shaders_of_the_data(self):
        for raw in (archive(), fz.bnsh()):
            with self.subTest(head=raw[:4]):
                want = self.loose(raw)
                self.assertTrue(want[0][1]); self.assertEqual(self.loose(emz(raw)), want)
        want = self.blob(fz.bnsh())
        self.assertTrue(want); self.assertEqual(self.blob(emz(fz.bnsh())), want)

    def test_damaged_files_are_named(self):
        raw = archive(); good = emz(raw)
        for bad in (good[:12], good[:-20], emz(raw, crc=1), emz(raw, size=len(raw) - 1), emz(raw, size=len(raw) + 1), good[:16] + b'\xff' * 32):
            with self.subTest(n=len(bad)):
                (_, keys, _, extra), log = self.loose(bad)
                self.assertEqual(keys, {}); self.assertEqual(extra[0], 'unreadable'); self.assertIn('EMZ', log)

    def test_the_expansion_budget_counts_the_header(self):
        with self.assertRaises(SystemExit): ss.scan_blob(emz(archive()), 'x', ss.Shaders(), 1, [10 ** 9, 8])


if __name__ == '__main__': unittest.main()
