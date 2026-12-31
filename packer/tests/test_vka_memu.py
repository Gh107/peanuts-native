"""Mesh draws through compute (rt-vk-backend diag/host/memu.rs, vka_memu_draw.inc; peanuts-docs/reference/rendering.md "Mesh draws through compute"): the generated headers are what their sources give
(the helper passes' SPIR-V from memu/*.comp, the test fixtures from engine/host/tests/memu/*.spvasm; skipped without glslangValidator / spirv-as), the record words the C header and
the GLSL passes share are one set, and the switches are documented. The SPIR-V conversion itself is checked by engine/host/tests t_android_memu."""
# omit the unused os import.
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
import unittest

REPO = Path(__file__).resolve().parents[2]
VKA = REPO / 'engine/gfx/vk_android'


class Memu(unittest.TestCase):
    def regen(self, script, out):
        with tempfile.TemporaryDirectory() as td:
            copy = Path(td) / 'before.h'
            shutil.copy(out, copy)
            try:
                subprocess.run([sys.executable, str(script)], check=True, capture_output=True)
                self.assertEqual(out.read_text(), copy.read_text(), '%s is not what %s makes: run it and commit the header' % (out.name, script.name))
            finally:
                shutil.copy(copy, out)

    @unittest.skipUnless(shutil.which('glslangValidator') and shutil.which('spirv-val'), 'needs glslangValidator and spirv-val')
    def test_helper_header_current(self):
        self.regen(VKA / 'memu/spv.py', VKA / 'vka_memu_helpers_spv.h')

    @unittest.skipUnless(shutil.which('spirv-as') and shutil.which('spirv-val'), 'needs spirv-as and spirv-val')
    def test_fixture_header_current(self):
        self.regen(REPO / 'engine/host/tests/memu/gen.py', REPO / 'engine/host/tests/memu/memu_fixtures.h')

    def test_record_words(self):
        # Every record word has its own index below the record size, and the GLSL passes use only names the header defines
        abi = dict(re.findall(r'^#define (VKA_MEMU_\w+) (\d+)', (VKA / 'vka_memu_abi.h').read_text(), re.M))
        words = {k: int(v) for k, v in abi.items() if k.startswith('VKA_MEMU_R_')}
        size = int(abi['VKA_MEMU_REC_WORDS'])
        spans = {'VKA_MEMU_R_TASK_X': 3, 'VKA_MEMU_R_MESH_X': 3, 'VKA_MEMU_R_DRAW': 5}
        taken = {}
        for k, v in words.items():
            for w in range(v, v + spans.get(k, 1)):
                self.assertLess(w, size, k)
                self.assertNotIn(w, taken, '%s overlaps %s' % (k, taken.get(w)))
                taken[w] = k
        for src in (VKA / 'memu').glob('*'):
            if src.suffix in ('.comp', '.glsl'):
                for name in re.findall(r'VKA_MEMU_\w+', src.read_text()):
                    self.assertIn(name, abi, '%s uses %s' % (src.name, name))

    @unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
    def test_mesh_skip_formats_keys_only_when_enabled(self):
        source = (VKA / 'vka_draw.c').read_text()
        start = source.index('{ const char *sk = VKA_ENV_STR("DM_VK_DRAW_SKIP_KEY")')
        code = r'''
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define VKA_ENV_STR(k) ({ const char *e_ = getenv(k); e_ && *e_ ? e_ : NULL; })   // (vka.h: the live value; the environment here)
static int formats, g_skipped;
#define snprintf(...) (formats++, snprintf(__VA_ARGS__))
static int draw(unsigned long long key) {   // (draw_shaders: a skipped draw returns 0)
    struct shader { unsigned long long key; } mesh = {key}, *sh[] = {[7] = &mesh};
''' + source[start:source.index('{ int c = mesh_cut(', start)] + r'''
    return 1;
}
int main(void) {
    draw(0xaf);
    setenv("DM_VK_DRAW_SKIP_KEY", "", 1); draw(0xaf);
    assert(!formats && !g_skipped);
    setenv("DM_VK_DRAW_SKIP_KEY", "0000000000000044,00000000000000af", 1);
    draw(0xaf);
    assert(g_skipped == 1);
    draw(0xbc);
    assert(g_skipped == 1);
}
'''
        with tempfile.TemporaryDirectory() as td:
            exe = Path(td) / 'mesh'
            subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-x', 'c', '-', '-o', str(exe)], input=code, text=True, check=True)
            subprocess.run([str(exe)], env={}, check=True)

    def test_switches_documented(self):
        env = (REPO / 'peanuts-docs/reference/env_switches.tsv').read_text()
        for name in ('DM_VK_MESH_EMU', 'DM_VK_MESH_EMU_MB'):
            self.assertRegex(env, r'(?m)^%s\t' % name)


if __name__ == '__main__':
    unittest.main()
