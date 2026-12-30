"""DM_NVN_TEXPOOL_RANGE (crates/rt-nvn/src/host/desc_pools.rs) on the crate's descriptor pools, without a game or a GPU. The scenarios:
without the switch registrations take the descriptor pools' host ID (base + ID; desc_pools.rs's small pools skip their reserved IDs) and no
line is added (the small pools' table); with it each pool's IDs are limited to its own range on top of that host ID,
also in a reused finalized range; the frame replayer's pools (nvn_dpool_base_set) are not limited; DM_NVN_TEXPOOL_RANGE=0
is the same as unset.
"""
from pathlib import Path
import os
import runpy
import subprocess
import sys
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'tests'))
from native_tools import c_host_lib  # noqa: E402
sys.path.pop(0)
PRELUDE = r'''
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_obj.h"
#include "rust_calls.h"
void nvn_dpool_base_set(const void *pool, int tex_base, int samp_base);
void gpb_set_tex_pool_n(int n) { (void)n; }
void gpb_reg_tex(int id, const tex_t *t, const view_t *v) { (void)t; (void)v; printf("REG %d\n", id); }
void gpb_reg_image(int id, const tex_t *t, const view_t *v) { (void)t; (void)v; printf("IMG %d\n", id); }
'''
MAIN = r'''
int main(int argc, char **argv) {
    static NVNtexturePool tp[4], rp; NVNtexture t; setvbuf(stdout, NULL, _IONBF, 0);
    const char *what = argc > 1 ? argv[1] : "";
    if (!strcmp(what, "pools")) {   // three pools of 2^20 entries, registrations into each, then a reused range for a small pool
        for (int i = 0; i < 3; i++) h_nvnTexturePoolInitialize(&tp[i], NULL, 0, 1 << 20);
        for (int k = 0; k < 70; k++) for (int i = 0; i < 3; i++) h_nvnTexturePoolRegisterTexture(&tp[i], 256 + k, &t, NULL);
        h_nvnTexturePoolRegisterTexture(&tp[1], 20000, &t, NULL);
        h_nvnTexturePoolRegisterImage(&tp[2], 300, &t, NULL);
        h_nvnTexturePoolFinalize(&tp[1]);
        h_nvnTexturePoolInitialize(&tp[3], NULL, 0, 300);   // takes pool #2's finalized range
        h_nvnTexturePoolRegisterTexture(&tp[3], 299, &t, NULL);
        h_nvnTexturePoolRegisterTexture(&tp[3], 600, &t, NULL);
    } else if (!strcmp(what, "replay")) {   // the frame replayer's pool: a base from the capture, no Initialize
        nvn_dpool_base_set(&rp, 70000, 0);
        h_nvnTexturePoolRegisterTexture(&rp, 123, &t, NULL);
    }
    return 0;
}
'''


class TexPoolRange(unittest.TestCase):
    exe = {}

    @classmethod
    def setUpClass(cls):
        lib = str(c_host_lib('rt-nvn', 'old-c'))
        cls.tmp = tempfile.TemporaryDirectory()
        cls.exe['texpool'] = Path(cls.tmp.name) / 'texpool'
        old_c = runpy.run_path(str(REPO / 'crates/rt-nvn/tests/old_c/generate.py'))
        old_c['with_the_crate']('texpool', PRELUDE + MAIN, lib, cls.exe['texpool'], cls.tmp.name)

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def run_case(self, what, rng=None):
        e = {k: v for k, v in os.environ.items() if k != 'DM_NVN_TEXPOOL_RANGE'}
        if rng is not None: e['DM_NVN_TEXPOOL_RANGE'] = str(rng)
        r = subprocess.run([str(self.exe['texpool']), what], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=e)
        self.assertEqual(r.returncode, 0, r.stdout)
        return [l.replace('[dm] ', 'LOG ', 1) for l in r.stdout.splitlines() if '[nvn] null device: ' not in l]

    def test_without_switch_base_plus_id_and_no_new_lines(self):
        out = self.run_case('pools')
        logs = [l for l in out if l.startswith('LOG ')]
        # only the lines the pool table already gave before DM_NVN_TEXPOOL_RANGE (desc_pools.rs: a later pool's numbering)
        self.assertEqual(logs, ['LOG [nvn] pool #2 (texture, 1048576 entries): numbered from 1048576 in the host table, separate from the earlier pools',
                                'LOG [nvn] pool #3 (texture, 1048576 entries): numbered from 2097152 in the host table, separate from the earlier pools'])
        self.assertIn('REG 1068576', out)          # pool #2's 20000: base + ID, kept
        self.assertIn('IMG 2097452', out)          # pool #3's image 300
        # the reused range: base + ID for 299 and 600, not limited. A 300-entry pool is small (desc_pools.rs): its base is the range's start - 256
        self.assertEqual(out[-2:], ['REG %d' % (1048576 - 256 + 299), 'REG %d' % (1048576 - 256 + 600)])

    def test_env_zero_is_off(self):
        out = self.run_case('pools', 0)
        self.assertFalse([l for l in out if 'texture pool range' in l or 'RED' in l])
        self.assertIn('REG 1068576', out)

    def test_range_limits_each_pool(self):
        out = self.run_case('pools', 16384)
        self.assertEqual(out[0], 'LOG [nvn] texture pool range: 16384 IDs of the host table at most for each texture pool (DM_NVN_TEXPOOL_RANGE)')
        self.assertIn('LOG [nvn] texture pool #2: 1048576 entries, IDs 0-16383 from host ID 16384 (DM_NVN_TEXPOOL_RANGE)', out)
        self.assertIn('REG %d' % (16384 + 256), out)
        self.assertIn('IMG %d' % (32768 + 300), out)
        self.assertNotIn('REG %d' % (16384 + 20000), out)
        self.assertIn('LOG [RED] texture pool #2: ID 20000 is past its host range of 16384 (DM_NVN_TEXPOOL_RANGE): the registration is dropped', out)
        self.assertIn('LOG [nvn] texture pool #1 (host base 0, range 16384): 64 registrations, highest ID 319', out)

    def test_reused_range_takes_the_new_pools_limit(self):
        out = self.run_case('pools', 16384)
        self.assertIn('LOG [nvn] texture pool #2: 300 entries, IDs 0-511 from host ID 16128 (DM_NVN_TEXPOOL_RANGE)', out)   # a small pool, base = range start - 256
        self.assertEqual(out[-2:], ['REG %d' % (16384 - 256 + 299),
                                    'LOG [RED] texture pool #2: ID 600 is past its host range of 512 (DM_NVN_TEXPOOL_RANGE): the registration is dropped'])
        self.assertNotIn('REG %d' % (16384 - 256 + 600), out)

    def test_replayer_pool_not_limited(self):
        for rng in (None, 16384):
            out = self.run_case('replay', rng)
            self.assertIn('REG 70123', out)
            self.assertFalse([l for l in out if 'RED' in l])


if __name__ == '__main__':
    unittest.main()
