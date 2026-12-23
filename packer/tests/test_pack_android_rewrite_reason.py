"""Why a module's rewrite stopped, on the error's first line (scripts/pack_android.py rewrite_stopped): the app's card keeps the [RED] line alone, and GitHub #2737's
said only "patch_nso.py exit code 1 on main:". Stand-in tools end as the rewriter can, through run_in_process, as on the phone. No game files."""
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / 'scripts'), str(REPO / 'packer')]
import pack_android   # noqa: E402


class RewriteReason(unittest.TestCase):
    def stopped(self, tool, rc=None, variant=''):
        """→ the error's lines, for a tool with this text (rc: the exit code the packer saw, None = the tool's own)"""
        with tempfile.TemporaryDirectory() as d:
            script, log = Path(d) / 'tool.py', Path(d) / 'rewrite_main.log'
            script.write_text(tool, encoding='utf-8')
            code = pack_android.run_in_process(script, [], {}, log)
            self.assertTrue(code)
            return str(pack_android.rewrite_stopped('main', code if rc is None else rc, log, variant)).split('\n')

    def test_an_exception(self):
        l = self.stopped("print('[RED] main: a cut was not found')\nprint('progress 5 100')\nraise KeyError('word at 0x1000')")
        self.assertEqual(l[0], "patch_nso.py ended with exit code 1 on main: KeyError: 'word at 0x1000'")   # the traceback, not the earlier red line
        self.assertIn('Traceback (most recent call last):', l)   # the log's end is still there

    def test_exceptions_without_a_text_or_with_a_module(self):
        self.assertEqual(self.stopped('raise MemoryError')[0], 'patch_nso.py ended with exit code 1 on main: MemoryError')
        self.assertEqual(self.stopped("import struct\nstruct.unpack('<I', b'')")[0], 'patch_nso.py ended with exit code 1 on main: struct.error: unpack requires a buffer of 4 bytes')

    def test_a_message_of_several_lines(self):
        self.assertEqual(self.stopped("raise RuntimeError('subst fail 1234\\nmore of it')", variant=' (variant 60fps)')[0],
                         'patch_nso.py ended with exit code 1 on main (variant 60fps): RuntimeError: subst fail 1234')

    def test_the_tools_own_words(self):
        self.assertEqual(self.stopped("import sys\nsys.exit('[RED] main: 3 cross-module branches cannot be kept')")[0],
                         'patch_nso.py ended with exit code 1 on main: main: 3 cross-module branches cannot be kept')
        self.assertEqual(self.stopped("import sys\nprint('progress 5 100')\nsys.exit('a text without a mark')")[0], 'patch_nso.py ended with exit code 1 on main: a text without a mark')

    def test_nothing_known(self):
        self.assertEqual(self.stopped("import sys\nprint('progress 5 100')\nsys.exit(3)")[0], 'patch_nso.py ended with exit code 3 on main:')

    def test_ended_by_a_signal(self):   # Android ending the worker: a red line it wrote before is not why
        self.assertEqual(self.stopped("import sys\nprint('[RED] main: a cut was not found')\nsys.exit(1)", rc=-9)[0], 'patch_nso.py ended with exit code -9 on main:')


if __name__ == '__main__':
    unittest.main()
