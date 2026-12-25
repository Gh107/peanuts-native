# SPDX-License-Identifier: GPL-3.0-only
"""A picked file is read through another app's provider, which may throw any RuntimeException (a grant it refuses, a failure of its own). Where the app reads one
it ends in a message, not in a crash. Against the sources."""
import re
import unittest
from pathlib import Path

JAVA = Path(__file__).resolve().parents[1] / 'app/src/main/java/dev/peanuts'
READS = {   # the method that reads the picked file
    'mods/ModImportUi.java': 'private static void copy(',
    'app/Lsfg.java': 'String install(Context c, Uri uri)',
    'app/TouchPage.java': 'private void importFrom(',
    'app/TouchSkins.java': '"skin-import"',
    'ui/LibrarySettings.java': 'why = "keys: "',
    'ui/ThemePage.java': '"peanuts-custom"',
}


class PickedFiles(unittest.TestCase):
    def test_a_provider_failure_is_caught(self):
        for name, mark in READS.items():
            src = (JAVA / name).read_text(encoding='utf-8')
            at = src.index(mark)
            body = src[at:src.index('\n    }\n', at)] if mark.endswith(('(', ')')) else src[src.rindex('new Thread(', 0, at):src.index('\n', at)]
            self.assertIn('openInputStream(', body, name)
            self.assertNotIn('why = e.getMessage();', body, name + ': an exception without a message read as success')
            self.assertTrue(re.search(r'catch \((java\.io\.)?IOException \| RuntimeException e\)', body), name)

    def test_a_picked_nup(self):
        self.assertIn('catch (FileNotFoundException | RuntimeException e) {', (JAVA / 'app/PickedNup.java').read_text(encoding='utf-8'))


if __name__ == '__main__':
    unittest.main()
