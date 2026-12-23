"""WriteTexels and the movie decoder's texture write refuse regions they cannot hold.

Compiles nvn_texture.c's write_texels .. nvn_host_write_texture with the Rust they call (crates/rt-texture/src/write_texels.rs)
under AddressSanitizer, one process per case, and checks that an out-of-range region is refused without a write, with a red
line, and an in-range one at a block-compressed level's edge is still written.
"""
import os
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
HLE_NVN = ROOT / 'engine/gfx/nvn/nvn_texture.c'

PRELUDE = r'''
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn.h"
#include "../tex/nvn_deswizzle.h"

static int g_red, g_written;
#define LOG(fmt, ...) ((void)fprintf(stderr, fmt "\n", ##__VA_ARGS__))
#define ONCE_LOG(fmt, ...) (g_red++, LOG(fmt, ##__VA_ARGS__))
#define die(...) abort()
#define MAGIC(a, b, c, d) ((uint32_t)(a) | (uint32_t)(b) << 8 | (uint32_t)(c) << 16 | (uint32_t)(d) << 24)
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__)
#define CTX(t) ((const tex_t *)(t))
typedef struct { uint32_t magic; nvn_texdesc d; nvn_texlayout L; uint8_t *mem; } tex_t;
typedef struct { uint8_t set_levels : 1, set_layers : 1; uint8_t base_level; uint16_t min_layer; } view_t;
static void dm_guest_write_prepare(void *p, size_t n) { (void)p; (void)n; }
static void gpb_tex_cpu_written(const tex_t *t) { (void)t; g_written++; }
static void gpb_tex_write_region(const tex_t *t, unsigned level, unsigned layer0, const NVNcopyRegion *r, const uint8_t *src, size_t row, size_t img) {
    (void)t; (void)level; (void)layer0; (void)r; (void)src; (void)row; (void)img; g_written++;
}
static int plat_mem_read(uint64_t a, void *out, size_t n) { (void)a; (void)out; (void)n; return 0; }
'''

MAIN = r'''
static tex_t *make(int target, int format, uint32_t w, uint32_t h, uint32_t d) {
    tex_t *t = calloc(1, sizeof *t);
    t->magic = MAGIC('T', 'E', 'X', 0);
    t->d = (nvn_texdesc){target, format, 0, 0, w, h, d, 1, 0, 0};
    nvn_tex_layout(&t->d, 0, &t->L);
    t->mem = calloc(1, t->L.size);   // exactly the storage, so a write past it is caught
    return t;
}
static uint8_t g_src[1 << 16];
static void refused(tex_t *t, NVNcopyRegion r) {
    uint8_t *before = malloc(t->L.size); memcpy(before, t->mem, t->L.size);
    g_red = g_written = 0;
    write_texels(t, NULL, &r, g_src, 0, 0);
    if (g_written || memcmp(before, t->mem, t->L.size)) { fprintf(stderr, "not refused: written %d\n", g_written); exit(2); }
    free(before);
}
// The block at (bx, by) of slice z of level 0 holds the first bytes of g_src
static void holds(tex_t *t, NVNcopyRegion r, uint32_t bx, uint32_t by, uint32_t z) {
    g_red = 0;
    write_texels(t, NULL, &r, g_src, 0, 0);
    int bw, bh, bpb = nvn_fmt_bpb(t->d.format, &bw, &bh);
    size_t lp = (t->d.width + bw - 1) / bw * bpb, lr = (t->d.height + bh - 1) / bh;
    uint8_t *lin = calloc(lp * lr * (t->d.depth ? t->d.depth : 1), 1);
    if (g_red || nvn_deswizzle(&t->d, &t->L, 0, 0, t->mem, lin, lp) || memcmp(lin + (z * lr + by) * lp + bx * bpb, g_src, bpb)) { fprintf(stderr, "not written\n"); exit(3); }
    free(lin);
}

int main(int argc, char **argv) {
    for (size_t i = 0; i < sizeof g_src; i++) g_src[i] = (uint8_t)(i * 7 + 1);
    const char *c = argc > 1 ? argv[1] : "";
    if (!strcmp(c, "2d_x_past_width")) refused(make(1, NVN_FORMAT_RGBA8, 16, 16, 1), (NVNcopyRegion){12, 15, 0, 8, 1, 1});
    else if (!strcmp(c, "2d_negative_x")) refused(make(1, NVN_FORMAT_RGBA8, 16, 16, 1), (NVNcopyRegion){-4, 0, 0, 4, 1, 1});
    else if (!strcmp(c, "2d_huge_width")) refused(make(1, NVN_FORMAT_RGBA8, 16, 16, 1), (NVNcopyRegion){0, 0, 0, INT_MAX, 1, 1});
    else if (!strcmp(c, "3d_z_past_depth")) refused(make(2, NVN_FORMAT_RGBA8, 8, 8, 4), (NVNcopyRegion){0, 0, 3, 8, 8, 2});
    else if (!strcmp(c, "bc_y_past_height")) refused(make(1, NVN_FORMAT_RGBA_DXT1, 16, 16, 1), (NVNcopyRegion){0, 16, 0, 4, 4, 1});
    else if (!strcmp(c, "bc_partial_block_edge")) {   // a 6-texel BC level is 2 blocks wide: x 4, width 4 is its second block
        holds(make(1, NVN_FORMAT_RGBA_DXT1, 6, 6, 1), (NVNcopyRegion){4, 4, 0, 4, 4, 1}, 1, 1, 0);
        holds(make(2, NVN_FORMAT_RGBA_DXT1, 6, 6, 2), (NVNcopyRegion){4, 4, 1, 4, 4, 1}, 1, 1, 1);
    } else if (!strcmp(c, "movie_8_byte_format")) {   // the decoder's frame: 16 rows of 16 RGBA texels
        tex_t *t = make(1, NVN_FORMAT_RGBA16F, 16, 16, 1);
        uint8_t *frame = malloc(16 * 16 * 4); memset(frame, 0x5a, 16 * 16 * 4);
        g_red = g_written = 0;
        if (nvn_host_write_texture(t, frame, 16, 16, 16 * 4, NULL, NULL) != NVN_FORMAT_RGBA16F || g_red != 1 || g_written) { fprintf(stderr, "not refused\n"); exit(2); }
        free(frame);
    } else if (!strcmp(c, "movie_rgba8")) {
        tex_t *t = make(1, NVN_FORMAT_RGBA8, 16, 16, 1);
        g_red = g_written = 0;
        if (nvn_host_write_texture(t, g_src, 16, 16, 16 * 4, NULL, NULL) != NVN_FORMAT_RGBA8 || g_red || !g_written) { fprintf(stderr, "not written\n"); exit(3); }
    } else { fprintf(stderr, "unknown case %s\n", c); return 1; }
    return 0;
}
'''

CASES = ['2d_x_past_width', '2d_negative_x', '2d_huge_width', '3d_z_past_depth', 'bc_y_past_height',
         'bc_partial_block_edge', 'movie_8_byte_format', 'movie_rgba8']


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class WriteTexelsBounds(unittest.TestCase):
    def test_regions(self):
        src = HLE_NVN.read_text()
        part = src[src.index('static PnTexStored stored('):]
        with tempfile.TemporaryDirectory() as d:
            c, exe = Path(d, 't_write_texels.c'), Path(d, 't_write_texels')
            c.write_text(PRELUDE + part + MAIN)
            r = subprocess.run(['cc', '-std=gnu11', '-O1', '-g', '-Wall', '-Werror', '-Wno-unused-function',
                                '-fsanitize=address,undefined', '-fno-sanitize-recover=all',
                                '-I', str(ROOT / 'engine/gfx/nvn/include'), '-I', str(ROOT / 'engine/gfx/nvn'),
                                '-o', str(exe), str(c), host_hal_lib(), '-lpthread', '-ldl', '-lm'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f'compile failed:\n{r.stderr}')
            for case in CASES:
                with self.subTest(case=case):
                    run = subprocess.run([str(exe), case], capture_output=True, text=True,
                                         env={**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'})
                    self.assertEqual(run.returncode, 0, run.stderr[-3000:])
                    self.assertEqual('[RED]' in run.stderr, case not in ('bc_partial_block_edge', 'movie_rgba8'), run.stderr[-3000:])


if __name__ == '__main__':
    unittest.main()
