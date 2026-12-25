"""Every movie::Decoder take-over runs on the big host stack (GitHub issues #3406, #3569).

The Binding of Isaac plays its ending movies from a thread with a 4 KB stack. The hooks ran on it, and the first log line after Start wrote below its one page. A hook added to
hle_movie.c on the caller's stack, or one with more arguments than the big-stack entry carries over (hle.h HLE_FORCE_BIG: 10 integer ones), fails here."""
import re
import unittest
from pathlib import Path

HOST = Path(__file__).resolve().parents[1] / 'engine' / 'host'


def hooks(text):
    """(line, macro after the file's own redefinitions, C name, argument list) of each take-over"""
    alias, out = {'HLE_FORCE': 'HLE_FORCE', 'HLE_FORCE_BIG': 'HLE_FORCE_BIG'}, []
    for m in re.finditer(r'^(?:#undef (?P<undef>HLE_FORCE)\b|#define HLE_FORCE (?P<to>\w+)|(?P<macro>HLE_FORCE(?:_BIG)?)\((?P<rest>[^{]*?)\)\s*\{)', text, re.M):
        if m['undef']:
            alias['HLE_FORCE'] = None
        elif m['to']:
            alias['HLE_FORCE'] = m['to']
        else:
            _, args = re.match(r'\s*"([^"]*)"\s*,\s*"(?:[^"\\]|\\.)*"\s*,(.*)', m['rest'], re.S).groups()
            fields = [a.strip() for a in args.split(',')]
            out.append((text.count('\n', 0, m.start()) + 1, alias[m['macro']], fields[1], fields[2:]))
    return out


class MovieHooks(unittest.TestCase):
    def setUp(self):
        self.hooks = hooks((HOST / 'hle_movie.c').read_text(encoding='utf-8'))

    def test_the_scan_sees_every_hook(self):
        self.assertEqual(len(self.hooks), len(re.findall(r'^HLE_FORCE', (HOST / 'hle_movie.c').read_text(encoding='utf-8'), re.M)))
        names = [h[2] for h in self.hooks]
        for f in ('h_movie_Decoder', 'h_movie_Start', 'h_movie_AcqIn', 'h_movie_SendIn', 'h_movie_RelOut', 'h_movie_DecD0'):
            self.assertIn(f, names)

    def test_every_hook_is_on_the_big_stack(self):
        self.assertEqual([f'hle_movie.c:{n} {f}' for n, macro, f, _ in self.hooks if macro != 'HLE_FORCE_BIG'], [], 'declare these with HLE_FORCE_BIG (hle.h)')

    def test_the_entry_carries_every_argument(self):
        self.assertEqual([f for _, _, f, args in self.hooks if len(args) > 10], [])


if __name__ == '__main__':
    unittest.main()
