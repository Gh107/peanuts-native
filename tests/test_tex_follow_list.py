"""The list of textures whose storage the CPU may fill (nvn_texture.c g_ft, texture follow) holds one entry for each live texture (GitHub issue #2585).

DRAGON BALL: Sparking! ZERO initializes its texture objects again without a Finalize. Each time the old entry stayed, the list grew from 2,900 to 81,500 in a session, and every
flush of a mapped range walked the dead ones over it, so the game slowed down match by match. The code is taken from nvn_texture.c as it is and compiled with stand-ins for the
replay; the list's address index (vka_spanix.h) and the rule for copied texture objects (vka_texown.h) are the real ones."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / 'engine/gfx/nvn/nvn_texture.c'

PRELUDE = r'''
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn_obj.h"
#include "../vk_android/vka_spanix.h"
#include "../vk_android/vka_texown.h"
#define LOG(...) ((void)0)
#define OLOG(...) ((void)0)
#define die(...) abort()
#define NVN(name, ret, ...) ret name(__VA_ARGS__)
#define TX(t) ((tex_t *)(t))
#define DM_GAME_TEX_FLUSH_UPLOAD 0
enum { SHK_TEX };
static int g_shp_place;
int nvn_tex_follow(void) { return 1; }
uint64_t nvn_new_serial(void) { static uint64_t n; return ++n; }
static int g_marked, g_ended, g_kept;
void gpb_tex_cpu_written(const tex_t *t) { (void)t; }
void gpb_tex_flushed(const tex_t *t) { (void)t; g_marked++; }
static nvn_hmap g_own;
static int holds(uintptr_t o, uint64_t s) { const tex_t *t = (const tex_t *)o; return t->magic == MAGIC('T', 'E', 'X', 0) && t->serial == s; }
void gpb_tex_init(const tex_t *t) { vto_own(&g_own, t->serial, t); }
int gpb_tex_release(tex_t *t) { int r = vto_release(&g_own, t->serial, t, holds); if (r) g_ended++; else g_kept++; return r; }   /* vka_tex.c */
static void nvn_gl_tex_release(uint64_t s) { (void)s; }
static void nvn_gl_tex_bind(uint64_t s, uint32_t n) { (void)s; (void)n; }
static void pc_use(const pool_t *p, char k, int64_t o, uint64_t n) { (void)p; (void)k; (void)o; (void)n; }
static int shp_use(int k, uint64_t a, uint64_t n, void *x, void *y) { (void)k; (void)a; (void)n; (void)x; (void)y; return 0; }
void gpb_pool_place(const void *p, uint64_t n, const char *why) { (void)p; (void)n; (void)why; }
void gpb_pool_need(const void *p, uint64_t n, const char *why) { (void)p; (void)n; (void)why; }
'''

MAIN = r'''
static int bad;
#define CHECK(c, ...) do { if (!(c)) { bad = 1; printf(__VA_ARGS__); printf("\n"); } } while (0)
static uint64_t listed(void) { uint64_t r, m; nvn_ft_stats(&r, &m); return r; }
int main(void) {
    pool_t pool = {MAGIC('P', 'O', 'O', 'L'), 0, aligned_alloc(1 << 16, 64 << 20), 64 << 20, NULL, 0};
    static NVNtexture t[300], copy;
    tex_builder_t b = {.d = {.target = NVN_TEXTURE_TARGET_2D, .format = NVN_FORMAT_RGBA8, .width = 256, .height = 256, .depth = 1, .levels = 1}, .pool = &pool};
    for (int i = 0; i < 300; i++) { b.off = (int64_t)(i % 100) << 18; nvnTextureInitialize(&t[i], (NVNtextureBuilder *)&b); }
    CHECK(listed() == 300, "300 textures: %d listed", (int)listed());
    // initialized again without a Finalize, at another place each time: still one entry a texture
    for (int n = 0; n < 50; n++) for (int i = 0; i < 40; i++) { b.off = (int64_t)((i + n) % 100) << 18; nvnTextureInitialize(&t[i], (NVNtextureBuilder *)&b); }
    CHECK(listed() == 300 && g_ended == 2000, "2000 textures initialized again: %d listed, %d ended", (int)listed(), g_ended);
    // a flush over the whole pool marks each live texture once and no dead one
    ft_flush(pool.mem, pool.size);
    CHECK(g_marked == 300 && listed() == 0, "a flush over all of them: %d marked, %d listed", g_marked, (int)listed());
    // a copy of a texture object: its Finalize, or a new texture in it, leaves the original's entry
    b.off = 0; nvnTextureInitialize(&t[0], (NVNtextureBuilder *)&b);
    CHECK(listed() == 1, "one texture: %d listed", (int)listed());
    copy = t[0]; nvnTextureFinalize(&copy);
    CHECK(listed() == 1 && nvn_ft_tracked(TX(&t[0])->serial) && g_kept == 1, "a copy finalized: %d listed", (int)listed());
    copy = t[0]; b.off = 1 << 20; nvnTextureInitialize(&copy, (NVNtextureBuilder *)&b);
    CHECK(listed() == 2 && nvn_ft_tracked(TX(&t[0])->serial), "a new texture in a copy: %d listed", (int)listed());
    nvnTextureFinalize(&copy); nvnTextureFinalize(&t[0]);
    CHECK(listed() == 0, "both finalized: %d listed", (int)listed());
    nvnTextureFinalize(&t[0]);   // twice: nothing to take
    puts(bad ? "FAIL" : "ok");
    return bad;
}
'''


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class FollowList(unittest.TestCase):
    def test_one_entry_a_live_texture(self):
        src = SOURCE.read_text(encoding='utf-8')
        part = src[src.index('static int tfu_key(void)'):src.index('NVN(nvnTextureGetFlags,')]
        with tempfile.TemporaryDirectory(prefix='tex_follow_') as d:
            c, exe = Path(d, 't.c'), Path(d, 't')
            c.write_text(PRELUDE + part + MAIN, encoding='utf-8')
            r = subprocess.run(['cc', '-std=gnu11', '-O1', '-g', '-Wall', '-Werror', '-Wno-unused-function', '-fsanitize=address,undefined', '-fno-sanitize-recover=all',
                                '-I', str(ROOT / 'engine/gfx/nvn'), '-I', str(ROOT / 'engine/gfx/nvn/include'), '-o', str(exe), str(c),
                                str(ROOT / 'engine/gfx/nvn/nvn_tex.c'), '-lpthread'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr[-4000:])
            r = subprocess.run([str(exe)], capture_output=True, text=True, timeout=120, env={'ASAN_OPTIONS': 'detect_leaks=0'})
            self.assertEqual((r.returncode, r.stdout.strip()), (0, 'ok'), r.stdout + r.stderr[-3000:])


if __name__ == '__main__':
    unittest.main()
