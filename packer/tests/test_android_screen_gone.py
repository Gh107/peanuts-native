# SPDX-License-Identifier: GPL-3.0-only
"""Work off the main thread can end after its screen was made anew (dark mode, a fold, the font size). Closing a dialog of the old screen or opening one there
ends the app, so every callback that does either asks first whether the screen is gone. isFinishing() alone does not tell: it is false for a screen made anew."""
import re
import unittest
from pathlib import Path

SRC = Path(__file__).resolve().parents[2] / 'app/src'

POST = re.compile(r'\brunOnUiThread\(|(?:\b(?:UI|ui|MAIN|main|h)|getMainLooper\(\)\))\.post\(')
DIALOG = re.compile(r'\.dismiss\(\)|\bnew (?:dev\.peanuts\.ui\.)?Sheet\(|(?<!BottomScreen\.)\bexplain\(|\berror\(|\bfailed\(|(?<![.\w])(?:added|offer)\(|\bKitFile\.take\(')
GUARD = re.compile(r'\bisDestroyed\(\)|\bgone\(\w*\)|\btry \{ (?:if \(.*?\) )?[\w\[\]]+\.dismiss\(\)|\bisActivityGone\(')
STRING = re.compile(r'"(?:\\.|[^"\\\n])*"')
# keysRefused and error of LibrarySettings ask themselves
OWN = {'LibrarySettings.java'}


def body(text, start):
    """The text from start to the bracket that closes the one before it"""
    depth, i = 1, start
    while depth and i < len(text):
        depth += {'(': 1, ')': -1}.get(text[i], 0)
        i += 1
    return text[start:i - 1]


def unguarded(text):
    out = []
    text = STRING.sub('""', text)
    for m in POST.finditer(text):
        b = body(text, m.end())
        while 'setOnClickListener(' in b:   # a tap comes from a screen that is there
            at = b.index('setOnClickListener(')
            b = b[:at] + b[at + len('setOnClickListener(') + len(body(b, at + len('setOnClickListener('))):]
        d = DIALOG.search(b)
        g = GUARD.search(b)
        if d and not (g and g.start() < d.start()):
            out.append(text.count('\n', 0, m.start()) + 1)
    return out


class ScreenGone(unittest.TestCase):
    def test_every_callback_asks(self):
        bad = []
        for s in ('main', 'ondevice'):
            for p in sorted((SRC / s / 'java').rglob('*.java')):
                if p.name not in OWN:
                    bad += [f'{p.relative_to(SRC)}:{n}' for n in unguarded(p.read_text(encoding='utf-8'))]
        self.assertEqual(bad, [], 'a dialog closed or opened on a screen that may be gone (Ui.gone)')

    def test_the_check_sees_the_pattern(self):
        self.assertEqual(unguarded('a.runOnUiThread(() -> { wait.dismiss(); });'), [1])
        self.assertEqual(unguarded('UI.post(() -> { if (!a.isFinishing()) new Sheet(a).show(); });'), [1])
        self.assertEqual(unguarded('UI.post(() -> { if (Ui.gone(a)) return; wait.dismiss(); });'), [])


if __name__ == '__main__':
    unittest.main()
