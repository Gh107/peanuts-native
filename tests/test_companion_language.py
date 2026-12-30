"""The language a companion is told (crates/rt-companion/src/host/runtime.rs start: PnRtConfig.language) is the one the game is given: hle_oe.c's dm_lang_index, run for
real against DM_LANG, and checked against the runtime's numbering (1 + Eden's Settings::Language, engine/peanuts/rt/shim/common/settings.h)."""
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import host_hal_lib
else:
    from native_tools import host_hal_lib

ROOT = Path(__file__).resolve().parents[1]

# By hand: the console's code, the runtime's Settings::Language name for it, and the number PnRtConfig.language carries
EXPECTED = [
    ('ja', 'Japanese', 1), ('en-US', 'EnglishAmerican', 2), ('fr', 'French', 3), ('de', 'German', 4), ('it', 'Italian', 5), ('es', 'Spanish', 6),
    ('ko', 'Korean', 8), ('nl', 'Dutch', 9), ('pt', 'Portuguese', 10), ('ru', 'Russian', 11), ('en-GB', 'EnglishBritish', 13), ('fr-CA', 'FrenchCanadian', 14),
    ('es-419', 'SpanishLatin', 15), ('zh-Hans', 'ChineseSimplified', 16), ('zh-Hant', 'ChineseTraditional', 17), ('pt-BR', 'PortugueseBrazilian', 18),
    ('pl', 'Polish', 19), ('th', 'Thai', 20),
]
# Tags as a phone or a player writes them, mapped to a code first (crates/rt-horizon/src/language.rs)
TAGS = [('fr-FR', 3), ('de_DE', 4), ('zh-TW', 17), ('zh-CN', 16), ('es-MX', 15), ('pt-br', 18), ('en-AU', 13), ('xx', 2), ('', 2)]


@unittest.skipUnless(shutil.which('cc'), 'no C compiler')
class CompanionLanguage(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        lib = host_hal_lib()
        cls.temp = tempfile.TemporaryDirectory(prefix='companion-language-')
        src = (ROOT / 'engine/host/hle_oe.c').read_text(encoding='utf-8')
        begin = src.index('static int dm_lang(void) {')
        end = src.index('int dm_lang_index(void) {', begin)
        end = src.index('\n}\n', end) + 3
        harness = Path(cls.temp.name) / 'lang.c'
        harness.write_text('''#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pn_horizon.h"
#define LOG(...) ((void)0)
#define pn_env_get getenv
''' + src[begin:end] + '''
int main(void) { printf("%d\\n", dm_lang_index()); return 0; }
''', encoding='utf-8')
        cls.exe = Path(cls.temp.name) / 'lang'
        subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Wno-unused-function', '-I', str(ROOT / 'engine/include'), str(harness), str(lib), '-lpthread', '-ldl', '-lm',
                        '-o', str(cls.exe)], check=True)

    @classmethod
    def tearDownClass(cls):
        cls.temp.cleanup()

    def index(self, tag):
        env = dict(os.environ)
        env.pop('DM_LANG', None)
        if tag is not None:
            env['DM_LANG'] = tag
        return int(subprocess.run([str(self.exe)], env=env, capture_output=True, text=True, check=True).stdout)

    def test_numbering_matches_the_runtime(self):
        settings = (ROOT / 'engine/peanuts/rt/shim/common/settings.h').read_text(encoding='utf-8')
        body = re.search(r'enum class Language : u32 \{(.*?)\};', settings, re.S).group(1)
        names = [n.strip() for n in body.replace('\n', ' ').split(',') if n.strip()]
        for code, name, number in EXPECTED:
            self.assertEqual(names.index(name) + 1, number, code)

    def test_console_codes(self):
        for code, _, number in EXPECTED:
            self.assertEqual(self.index(code), number, code)

    def test_tags_and_unset(self):
        for tag, number in TAGS:
            self.assertEqual(self.index(tag), number, tag)
        self.assertEqual(self.index(None), 2)

    def test_rt_start_passes_it(self):
        src = (ROOT / 'crates/rt-companion/src/host/runtime.rs').read_text(encoding='utf-8')
        self.assertIn('config.language = c::dm_lang_index();', src)


if __name__ == '__main__':
    unittest.main()
