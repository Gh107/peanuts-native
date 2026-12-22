// Resolve NVN storage here so the standalone Rust archive needs no NVN symbols.
#pragma once
#include "../nvn/nvn_tex.h"
#include "../../include/pn_texture.h"
#define NVN_BAND_MIN_BYTES (512u * 1024)

static inline PnTiledLevel nvn_tiled_level(const nvn_texdesc *d, unsigned level, unsigned layer) {
    PnTiledLevel l = {0};
    if (d->target == 5 || d->target == 6 || d->target == 10 || (d->flags & 0x50) || d->samples > 1 ||
        level >= 32 || level >= (d->levels ? d->levels : 1)) return l;
    int bw, bh, bpb = nvn_fmt_bpb(d->format, &bw, &bh);
    if (!bpb) return l;
    nvn_texlayout layout; nvn_tex_layout(d, &layout);
    if (layer >= layout.layers) return l;
    l.base = layer * layout.layer_size + nvn_tex_level_offset(d, level);
    l.bpb = bpb; l.gobs = nvn_tex_level_gobs(d, level);
    nvn_tex_level_tiles(d, level, &l.th, &l.td);
    return pn_tex_tiled_level(l, d->target, d->width, d->height, d->depth, level, bw, bh);
}
static inline int nvn_deswizzle_block_rows(const nvn_texdesc *d, unsigned level) {
    PnTiledLevel l = nvn_tiled_level(d, level, 0);
    return l.bpb ? (int)l.rows : -1;
}
static inline int nvn_deswizzle_bands(const nvn_texdesc *d, unsigned level, uint32_t *rows, uint64_t *bytes) {
    return d->target == 2 ? -1 : pn_tex_tiled_bands(nvn_tiled_level(d, level, 0), rows, bytes);
}
static inline int nvn_deswizzle_rows(const nvn_texdesc *d, unsigned level, unsigned layer, const void *src, void *dst, size_t pitch, uint32_t y0, uint32_t y1) {
    return pn_tex_move_tiled(nvn_tiled_level(d, level, layer), (uint8_t *)src, dst, pitch, true, y0, y1);
}
static inline int nvn_deswizzle(const nvn_texdesc *d, unsigned level, unsigned layer, const void *src, void *dst, size_t pitch) {
    return nvn_deswizzle_rows(d, level, layer, src, dst, pitch, 0, UINT32_MAX);
}
static inline int nvn_swizzle(const nvn_texdesc *d, unsigned level, unsigned layer, const void *src, size_t pitch, void *dst) {
    return pn_tex_move_tiled(nvn_tiled_level(d, level, layer), dst, (uint8_t *)src, pitch, false, 0, UINT32_MAX);
}
