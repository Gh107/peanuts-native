"""shader_split: Koei Tecmo KTGL '.ZL_' chunked zlib files (Marvel Ultimate Alliance 3's STAGE/ST*/ST*.pktf.ZL_ packages):
u32 inflated length, then chunks of a u32 stored length and one zlib stream (up to 32 KB inflated each), ended by a zero length at the end of the file.
Synthetic bytes only."""
import contextlib
import io
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'packer'))
sys.path.insert(0, str(REPO / 'packer/fuzz'))
import fuzz_shader_split as fz
ss = fz.ss


def pack_zl(data, size=0x8000):
    out = struct.pack('<I', len(data))
    for o in range(0, len(data), size):
        z = zlib.compress(data[o:o + size]); out += struct.pack('<I', len(z)) + z
    return out + bytes(4)


class KtZl(unittest.TestCase):
    def test_chunks_are_joined(self):
        data = bytes(range(256)) * 333   # 85,248 bytes: two full 32 KB chunks and a short one
        self.assertEqual(ss.kt_zl(pack_zl(data)), data)
        self.assertEqual(ss.kt_zl(pack_zl(b'')), b'')
        self.assertEqual(ss.kt_zl(pack_zl(data), max_bytes=len(data)), data)
        self.assertIsNone(ss.kt_zl(pack_zl(data), max_bytes=len(data) - 1))
        self.assertIsNone(ss.kt_zl(struct.pack('<I', (512 << 20) + 1) + bytes(4)))

    def test_malformed_files_are_left_alone(self):
        data = bytes(range(256)) * 200
        good = pack_zl(data, size=0x4000)
        first = good.find(zlib.compress(data[:0x4000]))
        bad_zlib = bytearray(good); bad_zlib[first + 2] ^= 1
        bad_header = bytearray(good); bad_header[first] = 0x79
        huge = bytes(4 * 1024 * 1024)
        huge_z = zlib.compress(huge)
        empty_z = zlib.compress(b'')
        cases = {
            'empty': b'',
            'short': good[:4],
            'no terminator': good[:-4],
            'trailing bytes': good + b'x',
            'truncated chunk': good[:-12],
            'length past file': good[:4] + struct.pack('<I', len(good)) + good[8:],
            'total too large': struct.pack('<I', len(data) + 1) + good[4:],
            'total too small': struct.pack('<I', len(data) - 1) + good[4:],
            'bad zlib': bytes(bad_zlib),
            'not zlib header': bytes(bad_header),
            'bytes after zlib stream': struct.pack('<I', len(data)) + struct.pack('<I', len(zlib.compress(data[:0x4000])) + 4) + zlib.compress(data[:0x4000]) + b'junk' + good[4 + 4 + len(zlib.compress(data[:0x4000])):],
            'chunk over 32 KB': pack_zl(bytes(0x8001), size=0x8001),
            'huge chunk over 32 KB': struct.pack('<I', len(huge)) + struct.pack('<I', len(huge_z)) + huge_z + bytes(4),
            'chunk inflating to nothing': struct.pack('<I', 0) + struct.pack('<I', len(empty_z)) + empty_z + bytes(4),
            'claimed data after zero': struct.pack('<I', 1) + bytes(4) + b'x',
        }
        for name, bad in cases.items():
            with self.subTest(case=name): self.assertIsNone(ss.kt_zl(bad))

    def scan(self, data, rel):
        with tempfile.TemporaryDirectory() as t, contextlib.redirect_stdout(io.StringIO()) as log:
            path = Path(t) / Path(rel).name; path.write_bytes(data)
            return ss.scan_file((str(path), rel)), log.getvalue()

    def test_scan_reads_the_inflated_package(self):
        raw = fz.glslc([fz.VS, fz.PS])
        (_, want, want_pairs, _), _ = self.scan(raw, 'STAGE/ST110/ST110.pktf')
        self.assertEqual({v[1] for v in want.values()}, {'vs', 'ps'}); self.assertEqual(len(want_pairs), 1)
        for rel in ('STAGE/ST110/ST110.pktf.ZL_', 'STAGE/ST110/ST110.pktf.zl_'):
            with self.subTest(rel=rel):
                (got_rel, keys, pairs, extra), log = self.scan(pack_zl(raw), rel)
                self.assertEqual((got_rel, pairs, extra, log), (rel, want_pairs, {}, ''))
                self.assertEqual({k: v[1:] for k, v in keys.items()}, {k: v[1:] for k, v in want.items()})
                self.assertEqual({v[0] for v in keys.values()}, {f'/{rel}#GLSLC@0x0#var'})

    def test_other_names_and_malformed_packages_are_not_taken(self):
        raw = fz.glslc([fz.VS, fz.PS])
        for rel, data in (('STAGE/ST110/ST110.pktf', pack_zl(raw)), ('STAGE/ST110/ST110.pktf.ZL_', pack_zl(raw)[:-4])):
            with self.subTest(rel=rel):
                (_, keys, pairs, extra), log = self.scan(data, rel)
                self.assertEqual((keys, pairs, extra, log), ({}, set(), {}, ''))


if __name__ == '__main__': unittest.main()
