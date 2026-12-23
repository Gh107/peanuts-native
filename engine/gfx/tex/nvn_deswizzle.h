// Resolve NVN storage here so the standalone Rust archive needs no NVN symbols.
#pragma once
#include "../nvn/nvn_tex.h"
#include "../../include/pn_texture.h"

#define nvn_tiled_level pn_tex_tiled_level   // L: d's layout
static inline int nvn_deswizzle_block_rows(const nvn_texdesc *d, const nvn_texlayout *L, unsigned level) {
    PnTiledLevel l = nvn_tiled_level(d, L, level, 0);
    return l.bpb ? (int)l.rows : -1;
}
static inline int nvn_deswizzle_bands(const nvn_texdesc *d, const nvn_texlayout *L, unsigned level, uint32_t *rows, uint64_t *bytes) {
    return d->target == 2 ? -1 : pn_tex_tiled_bands(nvn_tiled_level(d, L, level, 0), rows, bytes);
}
static inline int nvn_deswizzle_rows(const nvn_texdesc *d, const nvn_texlayout *L, unsigned level, unsigned layer, const void *src, void *dst, size_t pitch, uint32_t y0, uint32_t y1) {
    return pn_tex_move_tiled(nvn_tiled_level(d, L, level, layer), (uint8_t *)src, dst, pitch, true, y0, y1);
}
static inline int nvn_deswizzle(const nvn_texdesc *d, const nvn_texlayout *L, unsigned level, unsigned layer, const void *src, void *dst, size_t pitch) {
    return nvn_deswizzle_rows(d, L, level, layer, src, dst, pitch, 0, UINT32_MAX);
}
static inline int nvn_swizzle(const nvn_texdesc *d, const nvn_texlayout *L, unsigned level, unsigned layer, const void *src, size_t pitch, void *dst) {
    return pn_tex_move_tiled(nvn_tiled_level(d, L, level, layer), dst, (uint8_t *)src, pitch, false, 0, UINT32_MAX);
}
