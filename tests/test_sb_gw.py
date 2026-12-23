"""A sized storage buffer's stores as pending GPU writes (games/README.md, sb_gw): the Android replay counts the stores of a storage buffer bound with a size of
its own as pending GPU writes for buffer textures, as stores through storage texel buffers are (engine/gfx/vk_android/vka_draw.c stage_writes, vka_tbuf.h
vka_tbuf_sb_tb), for every game. It was the profile key sb_gw first: Hyrule Warriors: Age of Calamity (#936: its light list, stored by a dispatch and read by the
lit draws of the same submission, hung the GPU entering the save menu at 60 fps) and Fire Emblem: Three Houses (#281); no profile sets it now. The key stays
readable (`on` only) and changes nothing; its field in profile.bin went to tail_declared_sizes. DM_VK_SB_GW=0 (env.txt, Extra environment) turns it off for a diagnostic run.

Checked here: game.py's values, that no macro is left of it, tail_declared_sizes and tail_release in game.py and in the runtime profile (gen_runtime_profile.py), and the stage_writes
line cut from vka_draw.c and compiled with vka_tbuf.h over sizes, profile values and DM_VK_SB_GW set, unset and empty."""
from pathlib import Path
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
GAME = ROOT / 'games/game.py'
GEN = ROOT / 'engine/peanuts/profile/gen_runtime_profile.py'
DRAW = ROOT / 'engine/gfx/vk_android/vka_draw.c'
TBUF = ROOT / 'engine/gfx/vk_android/vka_tbuf.h'
ID = '0100000000F0F000'
TSV = ('title_id\t' + ID + '\nname\tTest\nprogram_id\t' + ID + '\nmodules\tmain\nromfs_marker\tromfs.img\n'
       'mem_reserve\t0x100000\nmem_alias\t0x100000\nmem_stack\t0x100000\napp_pool\t0x100000\n')


def header(rows=None, title=ID):
    """(exit code, output, the lines of the keys' macros) of game.py header: a synthetic profile with these rows, or a real one (rows None)"""
    with tempfile.TemporaryDirectory() as d:
        env = dict(os.environ)
        if rows is not None:
            Path(d, title).mkdir()
            (Path(d, title) / 'game.tsv').write_text(TSV + rows)
            env['DM_GAMES_DIR'] = d
        out = Path(d, 'game.h')
        r = subprocess.run([sys.executable, str(GAME), 'header', title, str(out)], env=env, capture_output=True, text=True)
        lines = [ln for ln in out.read_text().splitlines() if re.search('DM_GAME_(SB_GW|TAIL_DECLARED_SIZES|TAIL_RELEASE)', ln)] if out.exists() else []
    return r.returncode, (r.stderr + r.stdout).strip(), lines


def macros(sizes=0, release=0): return [f'#define DM_GAME_TAIL_DECLARED_SIZES {sizes}', f'#define DM_GAME_TAIL_RELEASE {release}']


TRUSTED = {'0100B99019412000'}   # the games whose profile sets tail_declared_sizes and tail_release


class GameKey(unittest.TestCase):
    def test_unset_is_off(self):
        self.assertEqual(header('')[::2], (0, macros()))

    def test_values(self):   # sb_gw `on` still builds, and nothing is left of it
        self.assertEqual(header('sb_gw\ton\n')[::2], (0, macros()))
        for key, on in (('tail_declared_sizes', macros(sizes=1)), ('tail_release', macros(release=1))):
            self.assertEqual(header(f'{key}\ton\n')[::2], (0, on))
            self.assertEqual(header(f'{key}\toff\n')[::2], (0, macros()))
            self.assertNotEqual(header(f'{key}\t1\n')[0], 0)

    def test_rejected(self):   # `off` included: it would read as an opt-out that the replay does not have
        for v in ('off', '0', '1', 'yes', 'ON'):
            rc, out, _ = header(f'sb_gw\t{v}\n')
            self.assertNotEqual(rc, 0, v)
            self.assertIn('sb_gw is on for every game', out, v)

    def test_real_profiles(self):   # no profile sets sb_gw
        titles = sorted(p.name for p in (ROOT / 'games').iterdir() if re.fullmatch(r'[0-9A-F]{16}', p.name) and (p / 'game.tsv').exists())
        self.assertGreater(len(titles), 100)
        for t in titles:
            rc, out, lines = header(None, t)
            self.assertEqual(rc, 0, f'{t}: {out}')
            self.assertEqual(lines, macros(int(t in TRUSTED), int(t in TRUSTED)), t)


READ = r'''
#include "profile_rt.h"
#include <stdio.h>
int main(int argc, char **argv) {   // the fields at their offsets in the host's own struct, from a profile.bin the generator wrote
    static unsigned char b[sizeof(dm_game_profile_t)]; FILE *f = fopen(argv[1], "rb");
    if (!f || fread(b, 1, sizeof b, f) != sizeof b) return 2;
    const dm_game_profile_t *p = (const dm_game_profile_t *)b; printf("%u %u\n", p->tail_declared_sizes, p->tail_release); return 0;
}
'''


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class RuntimeProfile(unittest.TestCase):   # the generic host's profile.bin carries the value (gen_runtime_profile.py; all fields: check-runtime-profile.sh)
    def test_value(self):
        with tempfile.TemporaryDirectory() as d:
            c = Path(d, 'read.c'); c.write_text(READ)
            subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-I', str(GEN.parent), '-o', str(Path(d, 'read')), str(c)], check=True)
            Path(d, 'games', ID).mkdir(parents=True); (Path(d, 'games', ID) / 'game.tsv').write_text(TSV + 'tail_declared_sizes\ton\ntail_release\ton\n')
            env = dict(os.environ, DM_GAMES_DIR=str(Path(d, 'games')))
            for title, want in ((ID, '1 1'), ('01007EF00011E000', '0 0')):   # (a synthetic profile that sets the keys; Breath of the Wild: no row)
                out = Path(d, title + '.bin')
                subprocess.run([sys.executable, str(GEN), 'profile', title, str(out)], check=True, capture_output=True, env=env)
                got = subprocess.run([str(Path(d, 'read')), str(out)], check=True, capture_output=True, text=True).stdout
                self.assertEqual(got.strip(), want, title)


PROG = r'''
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "vka_tbuf.h"
#define VKA_ENV(k, def) (getenv(k) && *getenv(k) ? atoi(getenv(k)) : (def))
#define DRAW_LIVE_BOOL(field, def) LIVE_##field(def)   // the live control vka_draw.c reads (rt-config fills it from the environment)
#define LIVE_sb_gw(def) VKA_ENV("DM_VK_SB_GW", def)
static int tb;   // 1: the store was kept as a storage texel buffer's (vka_tex_gw_tbuf), 0: as an opaque write (vka_tex_gw_opaque)
static uint64_t tracked, copied;   // copied: the bytes ShadowBufferPool copies back to guest memory after the fence (vka_shadow_note_write)
static void vka_tex_gw_tbuf(uint64_t a, uint64_t n) { (void)a; tracked = n; tb = 1; }
static void vka_tex_gw_opaque(uint64_t a, uint64_t n) { (void)a; tracked = n; tb = 0; }
static void vka_shadow_note_write(uint64_t a, uint64_t n) { if (a == 0x1000) copied += n; }
static void now(uint64_t size) {
    struct { uint64_t addr, size; } r_[1] = {{0x1000, size}}, *r = r_;
    struct { uint64_t range; } bi_ = {4038272}, *bi = &bi_; int i = 0;
    tb = -1; tracked = copied = 0;
    %(BLOCK)s
    printf("%%llu %%d %%llu %%llu\n", (unsigned long long)size, tb, (unsigned long long)tracked, (unsigned long long)copied);
}
int main(void) { now(0); now(16); now(4038272); now(1ull << 30); return 0; }
'''


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class StageWrites(unittest.TestCase):   # vka_draw.c stage_writes' writable storage buffer block as it is in the production file
    @classmethod
    def setUpClass(cls):
        m = re.search(r'if \(ok && storage && \(r\[i\]\.flags & DMSH_VK_BF_RW\)\) \{(.*?)\n\s*\}', DRAW.read_text(), re.S)
        assert m, 'writable storage buffer block not found in vka_draw.c'
        cls.tmp = tempfile.TemporaryDirectory()
        cls.bins = {}
        for prof in (0, 1):
            c = Path(cls.tmp.name, f'p{prof}.c')
            c.write_text(PROG % {'BLOCK': m[1]})
            b = Path(cls.tmp.name, f'p{prof}')
            subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-I', str(TBUF.parent), '-o', str(b), str(c)], check=True)
            cls.bins[prof] = b

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def rows(self, prof, player=None):
        env = {k: v for k, v in os.environ.items() if k != 'DM_VK_SB_GW'}
        if player is not None: env['DM_VK_SB_GW'] = player
        out = subprocess.run([str(self.bins[prof])], env=env, capture_output=True, text=True, check=True).stdout
        return [tuple(int(x) for x in ln.split()) for ln in out.splitlines()]

    # (declared size, texel-buffer flag, bytes tracked, bytes copied back on ShadowBufferPool): a widened descriptor (DM_VK_SB_UNBOUNDED) tracks only the declared
    # size when non-zero; an unsized buffer is not copied back, since its range holds other allocations the CPU may have written since
    ON = [(0, 0, 4038272, 0), (16, 1, 16, 16), (4038272, 1, 4038272, 4038272), (1 << 30, 1, 4038272, 4038272)]
    OFF = [(0, 0, 4038272, 0), (16, 0, 16, 16), (4038272, 0, 4038272, 4038272), (1 << 30, 0, 4038272, 4038272)]

    def test_every_game(self):   # on whatever the profile's field says
        for prof in (0, 1):
            self.assertEqual(self.rows(prof), self.ON, prof)

    def test_switch(self):
        for prof in (0, 1):
            self.assertEqual(self.rows(prof, '0'), self.OFF, prof)   # the diagnostic off, for any game
            self.assertEqual(self.rows(prof, '1'), self.ON, prof)
            self.assertEqual(self.rows(prof, ''), self.ON, prof)   # empty = unset: the default


if __name__ == '__main__':
    unittest.main()
