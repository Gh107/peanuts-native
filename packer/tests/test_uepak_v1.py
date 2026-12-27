"""Unreal Engine 4.20's version 1 shader code archives (Spyro Reignited Trilogy), read without the game's decoder."""
import hashlib
import io
from pathlib import Path
import struct
import sys
import tempfile  # a synthetic version 8 pak on disk
import unittest
from unittest import mock
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import uepak


def archive_v1(records):
    """A version 1 archive: u32 1, i32 count, per shader {hash 20, u64 offset, u32 size, u32 raw size, u8 frequency}, then the code"""
    head, code = bytearray(struct.pack('<Ii', 1, len(records))), bytearray()
    for raw, fr, packed in records:
        stored = zlib.compress(raw) if packed else raw
        head += hashlib.sha1(raw).digest() + struct.pack('<QIIB', len(code), len(stored), len(raw), fr)
        code += stored
    return bytes(head + code)


class V1Archive(unittest.TestCase):
    def test_decodes_to_a_version_2_archive(self):
        recs = [(b'LSLG' + b'p' * 300, 3, True), (b'LSLG' + b'v' * 40, 0, False), (b'LSLG' + b'c' * 900, 5, True)]
        b = uepak.archive_v1_decoded(archive_v1(recs))
        a = uepak.archive(b)
        self.assertEqual([fr for *_, fr in a['shaders']], [3, 0, 5])
        self.assertEqual(a['maps'], [])
        for (off, size, raw, _), (data, _, _) in zip(a['shaders'], recs):
            self.assertEqual(size, raw)
            self.assertEqual(b[a['code'] + off:a['code'] + off + size], data)

    # the early version 8 layout used by Minecraft Dungeons.
    def test_early_v8_shader_archive(self):
        name = b'ShaderArchive-Global-GLSL_SWITCH.ushaderbytecode\0'
        payload = archive_v1([(b'LSLG' + b'x' * 200, 3, True)])
        entry = struct.pack('<qqqB', 0, len(payload), len(payload), 0) + bytes(25)
        index = struct.pack('<i', 1) + b'\0' + struct.pack('<ii', 1, len(name)) + name + entry
        footer = bytes(17) + struct.pack('<IIQQ', uepak.PAK_MAGIC, 8, len(entry) + len(payload), len(index)) + bytes(20 + 4 * 32)
        with tempfile.TemporaryDirectory() as folder:
            pak = Path(folder) / 'test.pak'
            pak.write_bytes(entry + payload + index + footer)
            self.assertFalse(uepak.inline_shaders(str(pak)))
            with uepak.Pak(str(pak)).f as handle:
                self.assertEqual(uepak.pak_version(handle), 8)
            archives = list(uepak.v1_archives(folder))
            self.assertEqual([path for path, _ in archives], [name[:-1].decode()])
            self.assertEqual(len(uepak.archive(archives[0][1])['shaders']), 1)

    def test_a_short_stream_is_refused(self):
        bad = bytearray(archive_v1([(b'LSLG' + b'x' * 200, 3, True)]))
        struct.pack_into('<I', bad, 8 + 20 + 8 + 4, 999)   # the raw size: more than the stream inflates to
        with self.assertRaises(ValueError): uepak.archive_v1_decoded(bytes(bad))

    def test_a_version_2_archive_is_not_taken(self):
        with self.assertRaises(ValueError): uepak.archive_v1_decoded(struct.pack('<5I', 2, 0, 0, 0, 0))


class V1ArchivesSkip(unittest.TestCase):
    """A truncated version 1 archive or an unreadable member in a legacy pak is skipped with a red line, not raised"""
    def test_bad_archives_are_skipped(self):
        good = archive_v1([(b'LSLG' + b'g' * 100, 3, True)])
        short = archive_v1([(b'LSLG' + b'x' * 200, 3, True)])[:-20]
        class FakePak:
            files = dict.fromkeys(['a/Good.ushaderbytecode', 'a/Short.ushaderbytecode', 'a/Unreadable.ushaderbytecode'])
            def __init__(self, p, k): self.f = io.BytesIO()
            def read(self, name):
                if 'Unreadable' in name: raise ValueError('damaged entry')
                return good if 'Good' in name else short
        saved = uepak.paks, uepak.pak_version, uepak.Pak, uepak.Keys, uepak.open
        try:
            uepak.paks = lambda romfs: ['/r/pakchunk0-Switch.pak']
            uepak.pak_version = lambda f: 7
            uepak.Pak = FakePak
            uepak.Keys = lambda mains: (lambda p: None)
            uepak.open = lambda p, m: io.BytesIO(b'')
            out = io.StringIO(); real = sys.stdout; sys.stdout = out
            try: got = list(uepak.v1_archives('/r'))
            finally: sys.stdout = real
        finally:
            uepak.paks, uepak.pak_version, uepak.Pak, uepak.Keys, uepak.open = saved
        self.assertEqual([nm for nm, _ in got], ['Good.ushaderbytecode'])
        self.assertIn('[RED]', out.getvalue())
        self.assertIn('Short.ushaderbytecode', out.getvalue())

    def test_one_archive_is_held_at_a_time(self):
        """A patch pak's copy counts, and an archive is only read once the caller is done with the one before"""
        def one(tag): return archive_v1([(b'LSLG' + tag * 100, 3, True)])
        paks = {'/r/a-Switch.pak': {'x/A.ushaderbytecode': one(b'a'), 'x/B.ushaderbytecode': one(b'b'), 'x/C.ushaderbytecode': one(b'c')},
                '/r/a-Switch_P.pak': {'y/A.ushaderbytecode': one(b'p'), 'y/B.ushaderbytecode': None, 'y/C.ushaderbytecode': struct.pack('<I', 2) + bytes(16)}}
        read = []
        class FakePak:
            def __init__(self, p, k): self.path, self.data, self.files, self.f = p, paks[p], dict.fromkeys(paks[p]), io.BytesIO()
            def read(self, name):
                assert not self.f.closed
                read.append((self.path[3:-4], name))
                if self.data[name] is None: raise ValueError('damaged entry')
                return self.data[name]
        with mock.patch.multiple(uepak, paks=lambda romfs: list(paks), pak_version=lambda f: 7, Pak=FakePak, Keys=lambda mains: (lambda p: None)), \
                mock.patch.object(uepak, 'open', lambda p, m: io.BytesIO(b''), create=True):
            got = iter(uepak.v1_archives('/r'))
            name, b = next(got)
            self.assertEqual((name, b[-100:]), ('A.ushaderbytecode', b'p' * 100))
            self.assertEqual(read, [('a-Switch_P', 'y/A.ushaderbytecode')])
            # the patch's copy is damaged, or no version 1 archive: the other pak's
            self.assertEqual([(name, b[-100:]) for name, b in got], [('B.ushaderbytecode', b'b' * 100), ('C.ushaderbytecode', b'c' * 100)])


if __name__ == '__main__':
    unittest.main()
