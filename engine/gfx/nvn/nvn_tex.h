// NVN texture storage: the C names of crates/rt-texture/src/layout.rs and linear.rs, which have the rules and their reasons
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "../../include/pn_texture.h"

typedef PnNvnTexDesc nvn_texdesc;
typedef PnNvnTexLayout nvn_texlayout;

#define nvn_tex_layout pn_tex_layout
#define nvn_tiled_level pn_tex_tiled_level
#define nvn_tex_level_offset pn_tex_level_offset
#define nvn_tex_level_of pn_tex_level_of
#define nvn_tex_parent_off pn_tex_parent_offset
#define nvn_tex_level_gobs pn_tex_level_gobs
#define nvn_tex_level_tiles pn_tex_level_block
#define nvn_tex_sparse_tiles pn_tex_sparse_tiles
#define nvn_tex_linear_stride pn_tex_linear_stride
#define nvn_fmt_bpb pn_tex_block
// The text a texture's ask for placed memory carries (vka_mem.c gpb_pool_need's why, counted by reason on its "N placements" line): `what`, or `bc` for a block-compressed format
static inline const char *nvn_fmt_why(int format, const char *what, const char *bc) { int bw = 1; nvn_fmt_bpb(format, &bw, NULL); return bw > 1 ? bc : what; }
// A texture buffer of n elements of bpb bytes read as 2D rows of NVN_TBUF_ROW texels (the translator's wrapped 1D fetch, x & 0x3FFF / x >> 14): width, height and bytes per row of the
// linear 2D texture over the same memory. One row is n texels, its byte length rounded up to align (the linear-texture row alignment); more rows are full 16384-texel rows. 0 when n or bpb is 0
#define NVN_TBUF_ROW 16384u
static inline int nvn_tbuf_rows(uint64_t n, uint32_t bpb, uint32_t align, uint32_t *w, uint32_t *h, uint32_t *row) {
    if (!n || !bpb) return 0;
    if (!align) align = 1;
    *w = n < NVN_TBUF_ROW ? (uint32_t)n : NVN_TBUF_ROW;
    *h = (uint32_t)((n + NVN_TBUF_ROW - 1) / NVN_TBUF_ROW);
    uint64_t r = (uint64_t)*w * bpb; r = (r + align - 1) / align * align;
    *row = (uint32_t)r;
    return *h == 1 || r == (uint64_t)NVN_TBUF_ROW * bpb;   // several rows must lie back to back, as the wrapped address assumes
}
