"""ReadTexels refuses regions outside the texture, and reads a GPU-written image only with a region Vulkan's copy takes.

Compiles vka_tex_sync.c's gpb_read_texels with the real texture layout and swizzle code under AddressSanitizer (the image copy
stubbed), one process per case: a region outside the level, its depth or the texture's layers reads nothing and leaves
zeros in the destination; an in-range one, also at a block-compressed level's edge, is read.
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
VKA_TEX = ROOT / 'engine/gfx/vk_android/vka_tex.c'
LAYOUT = ROOT / 'engine/gfx/nvn/nvn_tex.c'

PRELUDE = r'''
#include <limits.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "nvn.h"
#include "../tex/nvn_deswizzle.h"

#define VLOG(fmt, ...) ((void)sizeof(printf(fmt, __VA_ARGS__)))
typedef struct { uint64_t serial; nvn_texdesc d; nvn_texlayout L; uint8_t *mem; void *pool; } tex_t;
struct vka_img { int gpu_owned; };   // the texture cache's image: pn_texture.h names the type, vka.h defines it
static vka_img g_img; static int g_have_img, g_gpu_calls; static NVNcopyRegion g_gpu_r;
static int vka_ok(void) { return 1; }
static vka_img *vka_tex_acquire(uint64_t serial) { (void)serial; return g_have_img ? &g_img : NULL; }
static void vka_tex_drop(vka_img *im) { (void)im; }
static int pool_sparse(void *pool) { (void)pool; return 0; }
static void nvn_sparse_copy(void *pool, uint8_t *out, uint64_t a, uint64_t n) { (void)pool; (void)out; (void)a; (void)n; }
static int rt_gpu(vka_img *im, unsigned level, unsigned layer0, const NVNcopyRegion *r, uint8_t *dst, size_t row, size_t img, size_t wb, size_t hb, int nz) {
    (void)im; (void)level; (void)layer0; (void)row; (void)img;
    g_gpu_calls++; g_gpu_r = *r; memset(dst, 0x77, wb * hb * (size_t)nz); return 1;
}
'''

MAIN = r'''
static tex_t *make(int target, int format, int flags, uint32_t w, uint32_t h, uint32_t d, uint32_t stride) {
    tex_t *t = calloc(1, sizeof *t);
    t->d = (nvn_texdesc){target, format, flags, 0, w, h, d, 1, stride, 0};
    nvn_tex_layout(&t->d, &t->L);
    t->mem = malloc(t->L.size);   // exactly the storage, so a read outside it is caught
    for (uint64_t i = 0; i < t->L.size; i++) t->mem[i] = (uint8_t)(i * 7 + 1);
    return t;
}
static size_t g_row, g_pitch;   // dst's pitches, as nvn_texture.c read_texels passes them
static size_t dst_size(const tex_t *t, NVNcopyRegion r) {
    int bw, bh, bpb = nvn_fmt_bpb(t->d.format, &bw, &bh);
    g_row = (size_t)((r.width + bw - 1) / bw) * bpb; g_pitch = g_row * (size_t)(((r.height > 0 ? r.height : 1) + bh - 1) / bh);
    return g_pitch * (size_t)(r.depth > 0 ? r.depth : 1);
}
static void refused(tex_t *t, NVNcopyRegion r, int gpu) {
    size_t n = dst_size(t, r); uint8_t *dst = malloc(n); memset(dst, 0xaa, n);
    g_have_img = g_img.gpu_owned = gpu; g_gpu_calls = 0;
    gpb_read_texels(t, 0, 0, &r, dst, g_row, g_pitch);
    for (size_t i = 0; i < n; i++) if (dst[i]) { fprintf(stderr, "not zeros at %zu\n", i); exit(2); }
    if (g_gpu_calls) { fprintf(stderr, "image copied\n"); exit(2); }
    free(dst);
}
// The region's first block is block (bx, by) of slice z of level 0
static void reads(tex_t *t, NVNcopyRegion r, uint32_t bx, uint32_t by, uint32_t z) {
    size_t n = dst_size(t, r); uint8_t *dst = calloc(1, n);
    g_have_img = g_img.gpu_owned = 0; g_gpu_calls = 0;
    gpb_read_texels(t, 0, 0, &r, dst, g_row, g_pitch);
    int bw, bh, bpb = nvn_fmt_bpb(t->d.format, &bw, &bh);
    size_t lp = (t->d.width + bw - 1) / bw * bpb, lr = (t->d.height + bh - 1) / bh;
    uint8_t *lin = calloc(lp * lr * (t->d.target == 2 ? t->d.depth : 1), 1);
    if (t->d.flags & NVN_TEXTURE_FLAGS_LINEAR) memcpy(lin, t->mem, lp * lr);
    else if (nvn_deswizzle(&t->d, 0, 0, t->mem, lin, lp)) { fprintf(stderr, "deswizzle failed\n"); exit(3); }
    if (g_gpu_calls || memcmp(dst, lin + (z * lr + by) * lp + bx * bpb, bpb)) { fprintf(stderr, "not read\n"); exit(3); }
    free(lin); free(dst);
}
// A GPU-written image: copied with region (x, y, w, h), or (w 0) read from the storage
static void gpu(tex_t *t, NVNcopyRegion r, int x, int y, int w, int h) {
    size_t n = dst_size(t, r); uint8_t *dst = calloc(1, n);
    g_have_img = g_img.gpu_owned = 1; g_gpu_calls = 0;
    gpb_read_texels(t, 0, 0, &r, dst, g_row, g_pitch);
    if (!w) { if (g_gpu_calls || dst[0] == 0x77) { fprintf(stderr, "image copied\n"); exit(4); } }
    else if (g_gpu_calls != 1 || g_gpu_r.xoffset != x || g_gpu_r.yoffset != y || g_gpu_r.width != w || g_gpu_r.height != h) {
        fprintf(stderr, "copy %d: %d,%d %dx%d\n", g_gpu_calls, g_gpu_r.xoffset, g_gpu_r.yoffset, g_gpu_r.width, g_gpu_r.height); exit(4);
    }
    free(dst);
}

int main(int argc, char **argv) {
    const char *c = argc > 1 ? argv[1] : "";
    if (!strcmp(c, "2d_x_past_width")) refused(make(1, NVN_FORMAT_RGBA8, 0, 64, 64, 1, 0), (NVNcopyRegion){60, 63, 0, 16, 1, 0}, 0);
    else if (!strcmp(c, "3d_z_past_depth")) refused(make(2, NVN_FORMAT_RGBA8, 0, 16, 16, 4, 0), (NVNcopyRegion){0, 0, 3, 16, 16, 4}, 0);
    else if (!strcmp(c, "array_layer_past_layers")) refused(make(4, NVN_FORMAT_RGBA8, 0, 16, 16, 2, 0), (NVNcopyRegion){0, 0, 1, 16, 16, 2}, 0);
    else if (!strcmp(c, "bc_x_past_width")) refused(make(1, NVN_FORMAT_RGBA_DXT1, 0, 64, 64, 1, 0), (NVNcopyRegion){60, 60, 0, 8, 4, 0}, 0);
    else if (!strcmp(c, "2d_huge_negative_x")) refused(make(1, NVN_FORMAT_RGBA8, 0, 64, 64, 1, 0), (NVNcopyRegion){-1000000, 0, 0, 4, 1, 0}, 0);
    else if (!strcmp(c, "linear_negative_x")) refused(make(1, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_LINEAR, 64, 64, 1, 256), (NVNcopyRegion){-1, 0, 0, 4, 1, 0}, 0);
    else if (!strcmp(c, "gpu_x_past_width")) refused(make(1, NVN_FORMAT_RGBA8, 0, 64, 64, 1, 0), (NVNcopyRegion){60, 0, 0, 16, 1, 0}, 1);
    else if (!strcmp(c, "whole_level")) reads(make(1, NVN_FORMAT_RGBA8, 0, 64, 64, 1, 0), (NVNcopyRegion){0, 0, 0, 64, 64, 0}, 0, 0, 0);
    else if (!strcmp(c, "linear_row")) reads(make(1, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_LINEAR, 64, 64, 1, 256), (NVNcopyRegion){4, 2, 0, 8, 1, 0}, 4, 2, 0);
    else if (!strcmp(c, "bc_partial_block_edge")) reads(make(1, NVN_FORMAT_RGBA_DXT1, 0, 6, 6, 1, 0), (NVNcopyRegion){4, 4, 0, 4, 4, 1}, 1, 1, 0);
    else if (!strcmp(c, "gpu_aligned")) gpu(make(1, NVN_FORMAT_RGBA8, 0, 64, 64, 1, 0), (NVNcopyRegion){3, 5, 0, 7, 0, 0}, 3, 5, 7, 1);
    else if (!strcmp(c, "gpu_bc_edge_clamped")) gpu(make(1, NVN_FORMAT_RGBA_DXT1, 0, 6, 6, 1, 0), (NVNcopyRegion){4, 4, 0, 4, 4, 1}, 4, 4, 2, 2);
    else if (!strcmp(c, "gpu_bc_unaligned_offset")) gpu(make(1, NVN_FORMAT_RGBA_DXT1, 0, 64, 64, 1, 0), (NVNcopyRegion){2, 0, 0, 4, 4, 1}, 0, 0, 0, 0);
    else if (!strcmp(c, "gpu_bc_partial_extent")) gpu(make(1, NVN_FORMAT_RGBA_DXT1, 0, 64, 64, 1, 0), (NVNcopyRegion){0, 0, 0, 6, 4, 1}, 0, 0, 0, 0);
    else { fprintf(stderr, "unknown case %s\n", c); return 1; }
    return 0;
}
'''

CASES = ['2d_x_past_width', '3d_z_past_depth', 'array_layer_past_layers', 'bc_x_past_width', '2d_huge_negative_x',
         'linear_negative_x', 'gpu_x_past_width', 'whole_level', 'linear_row', 'bc_partial_block_edge', 'gpu_aligned',
         'gpu_bc_edge_clamped', 'gpu_bc_unaligned_offset', 'gpu_bc_partial_extent']


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class ReadTexelsBounds(unittest.TestCase):
    def test_regions(self):
        src = VKA_TEX.read_text()
        start = src.index('void gpb_read_texels(')
        part = src[start:src.index('\n}\n', start) + 3]
        with tempfile.TemporaryDirectory() as d:
            c, exe = Path(d, 't_read_texels.c'), Path(d, 't_read_texels')
            c.write_text(PRELUDE + part + MAIN)
            r = subprocess.run(['cc', '-std=gnu11', '-O1', '-g', '-Wall', '-Werror', '-Wno-unused-function',
                                '-fsanitize=address,undefined', '-fno-sanitize-recover=all',
                                '-I', str(ROOT / 'engine/gfx/nvn/include'), '-I', str(ROOT / 'engine/gfx/nvn'),
                                '-o', str(exe), str(c), LAYOUT, host_hal_lib(), '-lpthread', '-ldl', '-lm'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f'compile failed:\n{r.stderr}')
            for case in CASES:
                with self.subTest(case=case):
                    run = subprocess.run([str(exe), case], capture_output=True, text=True,
                                         env={**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'})
                    self.assertEqual(run.returncode, 0, run.stderr[-3000:])


if __name__ == '__main__':
    unittest.main()
