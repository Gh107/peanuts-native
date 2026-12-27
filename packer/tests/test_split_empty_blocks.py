"""A compressed block without data in the game file is the file's fault, not a format the app cannot unpack (GitHub #2706 and #3420, The Hinokami Chronicles 2: 390
packages of one container, each with the decoder's "first byte is zero; this is likely not valid compressed data"; the card said "which is not a fault of your game
files"). The decoder is a stand-in program that speaks the host's pipe protocol. No game files."""
import os
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
PACK = REPO / 'app/src/ondevice/java/dev/peanuts/app/PackService.java'
PLANNER = PACK.with_name('PackJobPlanner.java')
TEXT = REPO / 'app/src/main/java/dev/peanuts/app/PrepareText.java'
sys.path[:0] = [str(REPO / 'packer'), str(REPO / 'tests')]
ENV = ('DM_GAME', 'DM_UE_HOST', 'DM_UE_HOST_LIB', 'DM_UE_MODULES', 'DM_OODLE_HOST', 'DM_OODLE_MODULES', 'DM_SPLIT_DECODER_OFF', 'DM_OODLE_OOZ', 'DM_OODLE_OOZ_LIB')
WORDS = ': the game file is damaged: '
# requests {u64 compressed size, u64 raw size, the bytes} → {u64 raw size, the bytes}, or 0 for a stream it refuses (rt-horizon's decoder_run.rs): here all but those that start with 8C
DECODER = """#!%s
import struct, sys
i, o = sys.stdin.buffer, sys.stdout.buffer
while len(h := i.read(16)) == 16:
    c, n = struct.unpack('<QQ', h); b = i.read(c); ok = b[:1] == b'\\x8c'
    o.write(struct.pack('<Q', n if ok else 0) + (b'D' * n if ok else b'')); o.flush()
"""


class SplitSide(unittest.TestCase):
    def setUp(self):
        self.old = {k: os.environ.get(k) for k in ENV}
        for k in ENV: os.environ.pop(k, None)
        self.tmp = tempfile.TemporaryDirectory(prefix='split_empty_')
        host = Path(self.tmp.name) / 'host'; host.write_text(DECODER % sys.executable, encoding='utf-8'); host.chmod(0o755)
        os.environ.update(DM_OODLE_HOST=str(host), DM_OODLE_MODULES=self.tmp.name, DM_SPLIT_DECODER_OFF='1', DM_GAME='0100000000010000')
        import shader_split
        self.ss, self.read, self.scan = shader_split, [], shader_split.ue_inline_shaders
        shader_split.ue_inline_shaders = lambda d, label, out, *a: self.read.append(label)  # pyright: ignore[reportAttributeAccessIssue]  (what was decoded, not scanned for shaders)

    def tearDown(self):
        self.ss.ue_inline_shaders = self.scan
        if self.ss._OODLE is not None: self.ss.oodle_close()
        for k, v in self.old.items():
            if v is None: os.environ.pop(k, None)
            else: os.environ[k] = v
        self.tmp.cleanup()

    def packages(self, *blocks):
        """ue_packages' answer for one package per block"""
        return self.ss.ue_packages([(f'/Paks/a.utoc#p{i}.uasset', lambda b=b: self.ss.oodle(b, 64)) for i, b in enumerate(blocks)], [])

    def test_an_empty_block_is_a_damaged_file(self):
        got = self.packages(b'\x8c' + bytes(39), bytes(40), bytes(20) + b'\x8c' * 20, b'\x8c' + bytes(39))
        self.assertEqual(got, ('unreadable', '/Paks/a.utoc#p1.uasset' + WORDS + 'a compressed block of 40 bytes has no data (all of it zeros)', 2))
        self.assertEqual(self.read, ['/Paks/a.utoc#p0.uasset', '/Paks/a.utoc#p3.uasset'], 'the packages after it are read')
        self.assertIn('(its first 20 bytes zeros)', self.packages(bytes(20) + b'\x8c' * 20)[1])

    def test_another_refusal_keeps_the_decoders_words(self):
        for b in (b'\x11' * 40, bytes(3) + b'\x11' * 37, b''):   # not a hole in the file
            why = self.packages(b)[1]
            self.assertIn('own decoder', why); self.assertNotIn('damaged', why)

    def test_a_trinity_file(self):
        import test_trinity_decode_isolation as t  # pyright: ignore[reportMissingImports]  (packer/tests is on the path at run time)
        b, at = t.pack_file([(3, 9, bytes(30))])
        p = Path(self.tmp.name) / 'data.trpfs'; p.write_bytes(b)
        got = self.ss.trinity_shaders(str(p), 'arc/data.trpfs', [(at, 'arc/a.trpak')], [])
        self.assertIn('/arc/data.trpfs#arc/a.trpak#0000000000000100' + WORDS, got[1]); self.assertIn(' of the file', got[1])


class AppSide(unittest.TestCase):
    def test_the_damaged_file_comes_before_the_decoder(self):
        src = PACK.read_text(encoding='utf-8')
        m = src[src.index('private String splitUnread('):src.index('static List<String> splitSkipped(')]
        self.assertIn('PrepareText.DAMAGED', m)
        planner = PLANNER.read_text(encoding='utf-8')
        self.assertLess(planner.index('w.contains(damagedMark)'), planner.index('w.contains("own decoder")'))
        self.assertIn('PrepareText.blocksEmpty(', m)
        self.assertIn(f'static final String DAMAGED = "{WORDS}";', TEXT.read_text(encoding='utf-8'), "the split's words")


if __name__ == '__main__':
    unittest.main()
