"""PEANUTS: a split whose files could not be read is not a dump without shaders. Since 0.1.10 the rewrite runs beside the split (#120) and the game's own decoder
waits for it (rewrite_wait.py); when that rewrite fails, every compressed file the decoder was asked for is left out ("unreadable:" lines), and a game whose
shaders are all compressed (an Unreal game's paks and containers) ends the split with an empty map. PackService.emptySplit then said "found no shaders ... Dump
the game again" (DRAGON BALL Sparking! ZERO on 0.1.10). It now asks splitUnread first, the same words splitMatchesProfile gives for left-out files, with a branch
of its own for the failed rewrite before the decoder's (whose words, "own decoder", its line would match)."""
import os
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
TOOLS = REPO / 'dm/gfx/tools'
PACK = REPO / 'android/app/src/ondevice/java/dev/peanuts/app/PackService.java'
PHRASE = 'the rewrite beside the split failed'
ENV = ('DM_GAME', 'PN_REWRITE_BESIDE_DONE', 'DM_UE_HOST', 'DM_UE_HOST_LIB', 'DM_UE_MODULES', 'DM_OODLE_HOST', 'DM_OODLE_MODULES', 'DM_SPLIT_DECODER_OFF', 'DM_OODLE_OOZ', 'DM_OODLE_OOZ_LIB')


class SplitSide(unittest.TestCase):
    def setUp(self):
        self.old = {k: os.environ.get(k) for k in ENV}
        self.tmp = tempfile.TemporaryDirectory(prefix='split_rewrite_')

    def tearDown(self):
        for k, v in self.old.items():
            if v is None: os.environ.pop(k, None)
            else: os.environ[k] = v
        self.tmp.cleanup()

    def test_a_failed_rewrite_leaves_each_package_out_with_its_reason(self):
        done = Path(self.tmp.name) / 'rewrite-beside.done'
        done.write_text('1\n')
        for k in ENV: os.environ.pop(k, None)
        os.environ.update(PN_REWRITE_BESIDE_DONE=str(done), DM_UE_HOST='host', DM_UE_HOST_LIB='lib', DM_UE_MODULES='mods', DM_SPLIT_DECODER_OFF='1', DM_GAME='010035F022078000')   # the phone's game decoder, no ooz
        sys.path.insert(0, str(TOOLS))
        import shader_split
        out = []
        got = shader_split.ue_packages([('/pakchunk0-Switch.utoc#a.uasset', lambda: shader_split.oodle(b'\x8c\x0a' + bytes(14), 64))], out)
        self.assertEqual(out, [])
        self.assertEqual((got[0], got[2]), ('unreadable', 1), 'the package is left out, the split goes on')
        self.assertIn(PHRASE, got[1], 'and its "unreadable:" line names the rewrite, which PackService.splitUnread looks for')


class AppSide(unittest.TestCase):
    def test_empty_split_asks_why_files_were_left_out_first(self):
        src = PACK.read_text(encoding='utf-8')
        empty = src[src.index('private String emptySplit('):]
        empty = empty[:empty.index('\n    }\n')]
        self.assertIn('String unread = splitUnread(j);', empty)
        self.assertLess(empty.index('splitUnread(j)'), empty.index('PrepareText.noShadersRead('), 'before "found no shaders ... dump again"')
        match = src[src.index('private String splitMatchesProfile('):src.index('private String emptySplit(')]
        self.assertIn('if (unread != null) return unread;', match, 'the same words when the tables differ')

    def test_the_rewrite_comes_before_the_decoder(self):
        src = PACK.read_text(encoding='utf-8')
        m = src[src.index('private String splitUnread('):src.index('static List<String> splitSkipped(')]
        self.assertIn(f'w.contains("{PHRASE}")', m)
        self.assertLess(m.index(PHRASE), m.index('w.contains("own decoder")'), 'its line says "own decoder" too')
        self.assertLess(m.index('w.contains("MemoryError")'), m.index(PHRASE))
        self.assertIn('PrepareText.FIX_RETRY', m[m.index(PHRASE):m.index('w.contains("own decoder")')], 'Retry: the rewrite runs again')
        self.assertIn(PHRASE, (TOOLS / 'rewrite_wait.py').read_text(encoding='utf-8'))


if __name__ == '__main__':
    unittest.main()
