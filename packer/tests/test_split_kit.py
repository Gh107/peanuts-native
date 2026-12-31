"""PhyreEngine's kit! archives (formats/ssr_kit.py): linked LZ4 blocks, stored files, graphics and headerless compute programs. No game files."""
from pathlib import Path
import os
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
os.environ.setdefault('DM_GAME', '010015100B514000')
import shader_split as split
import ssr_kit
import lz4.block

BLOCK = ssr_kit.BLOCK


def program(stage):
    code = bytearray(0x100)
    ctl = bytearray(0x850); ctl[:4] = split.CTL_MAGIC
    struct.pack_into('<I', ctl, 0x20, len(ctl))
    struct.pack_into('<I', ctl, 0x704, len(code))
    struct.pack_into('<I', ctl, 0x714, {'vs': 0, 'ps': 1, 'cs': 5}[stage])
    if stage == 'cs':
        code[:4] = b'\xe3\xe0\x07\x11'
        struct.pack_into('<3I', ctl, 0x748, 32, 1, 1)
    else:
        code[:4] = split.GFX_MAGIC
        struct.pack_into('<I', code, 0x30, {'vs': 1, 'ps': 5}[stage] << 10)
    return bytes(code + ctl)


def packed(data):
    out, before = b'', b''
    for i in range(0, len(data), BLOCK):
        b = lz4.block.compress(data[i:i + BLOCK], store_size=False, dict=before)
        out += struct.pack('<I', len(b)) + b; before = (before + data[i:i + BLOCK])[-BLOCK:]
    return out


def archive(folder, parts):
    """parts: [[(name hash, bytes, stored as it is)]] → the path of Data.kit"""
    rows = b''
    for p, files in enumerate(parts):
        blob = b''
        for name, data, raw in files:
            b = data if raw else packed(data)
            rows += ssr_kit.RECORD.pack(name, 1 if raw else 9, p, len(blob), len(b), len(data), bytes(20), 0); blob += b
        (Path(folder) / f'Data.kit.{p}').write_bytes(blob)
    head = b'kit!' + struct.pack('<3I', 1, 1, 1) + struct.pack('<QII', 0x40, sum(map(len, parts)), len(parts)) + bytes(0x40)
    path = Path(folder) / 'Data.kit'; path.write_bytes(head + rows + b'!tik'); return str(path)


EFFECT = b'RYHP' + bytes(60) + ssr_kit.EFFECT + bytes(range(256)) * 600 + b'x' + program('vs') + b'yy' + program('ps') + program('cs')


class Kit(unittest.TestCase):
    def scan(self, path):
        return split.scan_file_in((path, 'NVNKits/' + os.path.basename(path)))[1]

    def test_effects_in_every_part(self):
        with tempfile.TemporaryDirectory() as d:
            path = archive(d, [[(1, b'{}', True), (2, EFFECT, False)], [(3, EFFECT.replace(b'yy', b'zzz'), True)]])
            got = self.scan(path)
            self.assertEqual(sorted(v[1] for v in got.values()), ['cs', 'ps', 'vs'])
            self.assertTrue(all(v[0].startswith('/NVNKits/Data.kit#KIT@00000002#PHYRE@') for v in got.values()), got)

    def test_a_file_that_is_no_effect_is_left_alone(self):
        with tempfile.TemporaryDirectory() as d:
            path = archive(d, [[(1, EFFECT.replace(ssr_kit.EFFECT, b'PTexture2D'), False), (2, EFFECT[4:], False)]])
            self.assertEqual(self.scan(path), {})

    def test_parts_are_read_through_the_index_only(self):
        with tempfile.TemporaryDirectory() as d:
            path = archive(d, [[(1, EFFECT, True)]])
            self.assertEqual(self.scan(path + '.0'), {})
            os.remove(path)
            r = next(r for r in split.shader_readers.READERS if r.name == 'kit')
            self.assertFalse(r.takes(split._SS, path + '.0', 'Data.kit.0', bytes(16), ()))

    def test_damaged_archives_are_refused(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(archive(d, [[(1, EFFECT, False)]])); index = path.read_bytes()
            for bad in (index[:-1], index[:0x18] + b'\xff\xff\0\0' + index[0x1c:], index[:0x1c] + bytes(4) + index[0x20:]):
                with self.assertRaises(ValueError): ssr_kit.records(bad)
            part = Path(d) / 'Data.kit.0'; data = part.read_bytes(); part.write_bytes(data[:len(data) // 2])
            with self.assertRaises(ValueError), open(part, 'rb') as f: list(ssr_kit.blocks(f, 0, 9, len(data), len(EFFECT)))


if __name__ == '__main__': unittest.main()
