"""The library's request codes: every file or folder picker and page MainActivity starts has a number of its own, because MainActivity.onActivityResult asks one
after the other and the first that knows the number takes the answer (amiibo's Import lost its files to Themes' 87 and the game pictures' 88)."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SRC = [REPO / 'android/app/src/main/java', REPO / 'android/app/src/ondevice/java']
CONSTANTS = re.compile(r'static final int ((?:[A-Z_]+ = \d+(?:, )?)+)')
CODE = re.compile(r'\b((?:REQ|REQUEST|PICK|CREATE)(?:_[A-Z_]+)?) = (\d+)')
KIND = re.compile(r'", (\d+), \d+, (?:true|false),\s+new FolderKind\.Store')


def codes(name, text):
    """The codes in a Java file whose answer comes to MainActivity; a page with its own onActivityResult keeps its own, but the page itself is opened with REQUEST"""
    own = name != 'MainActivity.java' and 'void onActivityResult(' in text
    out = [(n, int(v)) for c in CONSTANTS.findall(text) for n, v in CODE.findall(c)
           if not (own and not n.startswith('REQUEST')) and n != 'REQ_NOTIFY']   # a permission: its answer goes to onRequestPermissionsResult
    return out + [('folder kind', int(v)) for v in KIND.findall(text)]


def shared(files):
    seen = {}
    for name, text in files:
        for n, v in codes(name, text):
            seen.setdefault(v, []).append(f'{name} {n}')
    return {v: w for v, w in seen.items() if len(w) > 1}


class RequestCodes(unittest.TestCase):
    def files(self):
        return [(p.name, p.read_text(encoding='utf-8')) for s in SRC for p in sorted(s.rglob('*.java'))]

    def test_every_code_is_one_pickers(self):
        self.assertEqual(shared(self.files()), {})

    def test_the_search_finds_them(self):
        found = {n for name, text in self.files() for n in codes(name, text)}
        for n in (('REQ_FILES', 94), ('REQ_FOLDER', 95), ('REQUEST', 87), ('REQ_COVER', 88), ('PICK_GAME', 1), ('folder kind', 61), ('folder kind', 75)):
            self.assertIn(n, found)
        self.assertNotIn(('REQ_EXPORT', 92), found)   # ThemePage's own
        self.assertEqual(shared([('A.java', 'static final int REQ_A = 1, REQ_B = 2;'), ('B.java', 'static final int REQ_C = 2;')]),
                         {2: ['A.java REQ_B', 'B.java REQ_C']})


if __name__ == '__main__':
    unittest.main()
