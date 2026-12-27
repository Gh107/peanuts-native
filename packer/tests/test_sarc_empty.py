"""Empty SARC members in archives without trailing alignment padding."""
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import os
_had = os.environ.get('DM_GAME'); os.environ['DM_GAME'] = '0100620012D6E000'   # shader_split loads a profile at import
import shader_split as split
if _had is None: del os.environ['DM_GAME']
else: os.environ['DM_GAME'] = _had


def archive(start, end):
    data = bytearray(80)
    struct.pack_into('<4sHHII', data, 0, b'SARC', 20, 0xfeff, 83, 80)
    struct.pack_into('<4sHHI', data, 20, b'SFAT', 12, 2, 101)
    struct.pack_into('<IIII', data, 32, 0, 0, 0, 3)
    struct.pack_into('<IIII', data, 48, 0, 0, start, end)
    struct.pack_into('<4sHH', data, 64, b'SFNT', 8, 0)
    return bytes(data) + b'abc'


class EmptyMemberTests(unittest.TestCase):
    def test_unpadded(self):
        for offset in (4, 0x100, 0x103):
            self.assertEqual(list(split.sarc_members(archive(offset, offset))), [('#0', b'abc')])

    def test_empty_at_eof_still_present(self):
        self.assertEqual(list(split.sarc_members(archive(3, 3))), [('#0', b'abc'), ('#1', b'')])

    def test_invalid(self):
        for start, end in ((0x104, 0x104), (4, 5), (2, 4), (3, 2)):
            with self.assertRaisesRegex(SystemExit, 'SARC member'):
                list(split.sarc_members(archive(start, end)))
