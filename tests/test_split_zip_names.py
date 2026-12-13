"""ZIP shader sources with different separator spelling in their two headers."""
import importlib.util
import io
import os
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
import zipfile


NAME = 'archive/samples/example.bin'
DATA = b'Synthetic shader archive member' * 8


def archive(method=zipfile.ZIP_STORED, local_name=NAME.replace('/', '\\')):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, 'w', compression=method) as out:
        out.writestr(NAME, DATA)
    contents = bytearray(buffer.getvalue())
    assert len(local_name) == len(NAME)
    contents[30:30 + len(NAME)] = local_name.encode('ascii')
    return contents


class ZipLocalNames(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        source = Path(__file__).resolve().parents[1] / 'dm/gfx/tools/shader_split.py'
        spec = importlib.util.spec_from_file_location('shader_split_zip_names_test', source)
        cls.split = importlib.util.module_from_spec(spec)
        with TemporaryDirectory() as profile:
            (Path(profile) / 'game.tsv').write_text(
                'shader_groups\t/archive/=shader\nshader_note\tSynthetic ZIP fixtures\n', encoding='utf-8')
            with patch.dict(os.environ, {'DM_GAME': profile}), patch.object(sys, 'path', sys.path.copy()):
                spec.loader.exec_module(cls.split)

    def test_separator_difference_keeps_the_directory_entry(self):
        for method in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED):
            with self.subTest(method=method), zipfile.ZipFile(io.BytesIO(archive(method))) as source:
                with self.assertRaises(zipfile.BadZipFile):
                    source.read(NAME)
                self.assertEqual(self.split.zip_member(source, NAME), DATA)
                self.assertEqual(source.getinfo(NAME).orig_filename, NAME)

    def test_normal_member(self):
        with zipfile.ZipFile(io.BytesIO(archive(local_name=NAME))) as source:
            self.assertEqual(self.split.zip_member(source, NAME), DATA)

    def test_different_name_is_rejected(self):
        with zipfile.ZipFile(io.BytesIO(archive(local_name=NAME.replace('example', 'another')))) as source:
            with self.assertRaises(zipfile.BadZipFile):
                self.split.zip_member(source, NAME)

    def test_local_metadata_must_match(self):
        for offset, value in ((6, 8), (8, 8), (14, 0), (18, len(DATA) + 1), (22, len(DATA) - 1), (28, 1000)):
            with self.subTest(offset=offset):
                contents = archive()
                struct.pack_into('<H', contents, offset, value)
                with zipfile.ZipFile(io.BytesIO(contents)) as source:
                    with self.assertRaises(zipfile.BadZipFile):
                        self.split.zip_member(source, NAME)

    def test_crc_is_still_checked(self):
        contents = archive()
        contents[30 + len(NAME)] ^= 1
        with zipfile.ZipFile(io.BytesIO(contents)) as source:
            with self.assertRaisesRegex(zipfile.BadZipFile, 'CRC'):
                self.split.zip_member(source, NAME)


if __name__ == '__main__':
    unittest.main()
