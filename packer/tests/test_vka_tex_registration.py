"""Run the production texture registration path without a Vulkan device."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
SOURCE = REPO / 'engine/gfx/vk_android/vka_tex.c'
PRELUDE = r'''
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#define NVN_TEXTURE_TARGET_BUFFER 11
#define VLOG(...) ((void)0)
#define VRED_ONCE(...) ((void)0)   /* PEANUTS(upstream-candidate): treg_add can fail */
typedef struct { uint64_t serial; void *pool; struct { int target; } d; } tex_t;
typedef struct { int set_target, target; } view_t;
typedef struct { tex_t t; view_t v; uint8_t has_v, img; uint64_t pgen; } treg_ent;
static pthread_mutex_t g_tmu = PTHREAD_MUTEX_INITIALIZER;
#include "vka_treg.h"   // PEANUTS(upstream-candidate): the sparse registry the functions below use
static int g_gpu_end;
static _Atomic uint32_t *g_tver;
static uint32_t g_again, g_nagain;   // the pool's tables (rt-texture's pool.rs) are told of each registration; that they list an ID once: its tests
static void pn_vkb_pool_again(uint32_t id) { g_again = id; g_nagain++; }
static _Atomic uint8_t *g_tisbuf;
static uint64_t nvn_pool_live(void *pool, void *unused, void *also_unused) {
    (void)pool; (void)unused; (void)also_unused; return 7;
}
'''
MAIN = r'''
int main(void) {
    const int id = 1031;
    tex_t texture = {.serial = 42, .d.target = NVN_TEXTURE_TARGET_BUFFER};
    view_t image_view = {.set_target = 1, .target = 2};
    view_t buffer_view = {.set_target = 1, .target = NVN_TEXTURE_TARGET_BUFFER};
    treg(id, &texture, NULL, 0);
    assert(vka_tex_id_is_buffer(id));
    assert(treg_lookup(id)->t.serial == 42 && treg_lookup(id)->pgen == 7 && g_gpu_end == id + 1);   // PEANUTS(upstream-candidate)
    assert(atomic_load(&g_tver[id]) == 1 && g_nagain == 1 && g_again == id);
    treg(id, NULL, NULL, 0);
    assert(!vka_tex_id_is_buffer(id));
    treg_ent cleared = {0};
    assert(memcmp(treg_lookup(id), &cleared, sizeof cleared) == 0);   /* PEANUTS(upstream-candidate) */
    assert(atomic_load(&g_tver[id]) == 2 && g_nagain == 2 && g_again == id);
    // A view overrides a live texture's target, but cannot make a NULL registration live.
    treg(id, &texture, &image_view, 1);
    assert(!vka_tex_id_is_buffer(id) && treg_lookup(id)->img && treg_lookup(id)->has_v);   // PEANUTS(upstream-candidate)
    texture.d.target = 2;
    treg(id, &texture, &buffer_view, 0);
    assert(vka_tex_id_is_buffer(id));
    treg(id, NULL, &buffer_view, 1);
    assert(!vka_tex_id_is_buffer(id));
    assert(memcmp(treg_lookup(id), &cleared, sizeof cleared) == 0);   /* PEANUTS(upstream-candidate) */
    assert(atomic_load(&g_tver[id]) == 5 && g_nagain == 5 && g_again == id);
    // Clearing a never-registered ID, and rejecting IDs outside the table.
    treg(id + 1, NULL, NULL, 1);
    assert(!vka_tex_id_is_buffer(id + 1) && g_nagain == 6 && g_again == id + 1);
    treg(-1, NULL, NULL, 0);
    // PEANUTS(upstream-candidate): an ID of a later full-size pool is kept on the CPU side only: looked up, the tables are not told, and it has no version
    treg(1 << 20, NULL, NULL, 0);
    texture.d.target = NVN_TEXTURE_TARGET_BUFFER; texture.serial = 43;
    treg((1 << 20) + 5, &texture, NULL, 0);
    assert(treg_lookup((1 << 20) + 5)->t.serial == 43 && vka_tex_id_is_buffer((1 << 20) + 5) && !treg_lookup((1 << 20) + 6)->t.serial);
    assert(g_nagain == 6 && g_gpu_end == id + 2);
    treg(TREG_PAGES * TREG_PAGE, &texture, NULL, 0);
    assert(!treg_lookup(TREG_PAGES * TREG_PAGE)->t.serial);
    for (int i = 0; i < TREG_PAGES; i++) free(g_tpage[i]);
    free(g_tver); free(g_tisbuf);
    return 0;
}
'''


class TextureRegistration(unittest.TestCase):
    def test_register_clear_and_view_targets(self):
        cc = shutil.which('cc')
        if not cc:
            self.skipTest('needs a C compiler')
        source = SOURCE.read_text()
        # Compile the actual registration functions, not a test copy.
        functions = source[source.index('static void treg(int id,'):source.index('void gpb_reg_tex(int id,')]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            (path / 'registration.c').write_text(PRELUDE + functions + MAIN)
            build = subprocess.run([cc, '-std=c11', '-O1', '-fsanitize=undefined', '-fno-sanitize-recover=all',
                                    '-pthread', '-I', str(SOURCE.parent),  # vka_treg.h
                                    str(path / 'registration.c'), '-o', str(path / 'registration')],
                                   capture_output=True, text=True)
            self.assertEqual(build.returncode, 0, build.stderr)
            run = subprocess.run([str(path / 'registration')], capture_output=True, text=True)
            self.assertEqual(run.returncode, 0, run.stderr)


if __name__ == '__main__':
    unittest.main()
