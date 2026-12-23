// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "nvn_deswizzle.h"
#include "nvn_tex.h"

static void check(int fmt, uint32_t w, uint32_t h, uint32_t levels, uint32_t bpb_img) {
    nvn_texdesc d = {1 /* 2D */, fmt, 0, 0, w, h, 1, levels, 0};
    nvn_texlayout L = {0};
    nvn_tex_layout(&d, 0, &L);
    uint64_t end_prev = 0;
    for (uint32_t lv = 0; lv < levels; lv++) {
        PnTiledLevel g = nvn_tiled_level(&d, &L, lv, 0);
        printf("fmt %#x %ux%u level %u\n", fmt, w, h, lv);
        fflush(stdout); /* (a failing assert below follows this line) */
        assert(!g.td && g.slices == 1 && g.bpb == bpb_img && g.base % 4 == 0);
        assert(g.gobs == nvn_tex_level_gobs(&d, lv));
        uint64_t bytes = nvn_tiled_level_bytes(g.gobs, g.rows, g.th);
        assert(g.gobs && bytes && g.base + bytes <= L.size);
        assert(g.base >= end_prev); /* levels in order, no overlap */
        assert(g.row_bytes == ((w >> lv ? w >> lv : 1) * bpb_img) && g.rows == (h >> lv ? h >> lv : 1));
        end_prev = g.base + bytes;
    }
}
int main(void) {
    assert(nvn_tiled_level_bytes(3, 16, 1) == 3072);
    assert(nvn_tiled_level_bytes(3, 17, 1) == 6144);
    check(0x29, 256, 256, 9, 8); /* RGBA16F, the full chain (mip 1 = 128x128) */
    check(0x6, 192, 192, 8, 2);  /* R16 */
    check(0x6, 96, 96, 7, 2);
    return 0;
}
