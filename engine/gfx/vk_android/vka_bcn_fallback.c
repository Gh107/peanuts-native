// Peanuts Native — Software BC1-BC7 decoding: bridge to the Rust decoder in rt-texture
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native vka_bcn_fallback.c by igawa6.
#if defined(__ANDROID__) || defined(VKA_BCN_HOST_TEST)

#include "vka_hal.h"

#include "../../include/pn_texture.h"

#ifdef TESTLAB_INJECT_BCN
// Testlab injection: corrupt the low three bits of the first decoded channel so
// any path using the software BCn fallback decodes slightly wrong texels.
static void testlab_inject_bcn_corrupt(uint8_t *dst, uint32_t w, uint32_t h, uint32_t d,
                                       size_t dst_row_bytes, size_t bpp) {
    if (!dst || !w || !h || !d || !dst_row_bytes || !bpp) return;
    for (uint32_t z = 0; z < d; z++)
        for (uint32_t y = 0; y < h; y++) {
            uint8_t *row = dst + ((size_t)z * h + y) * dst_row_bytes;
            for (uint32_t x = 0; x < w; x++) row[(size_t)x * bpp] ^= 0x07;
        }
}
#endif

int vka_bcn_is_nvn(int f) {
    return pn_bcn_is_nvn_format(f) ? 1 : 0;
}

int vka_bcn_fallback_decode(int nf, uint32_t w, uint32_t h, uint32_t d,
                            const uint8_t *src, size_t src_row_bytes,
                            uint8_t *dst, size_t dst_row_bytes) {
    PnBcnFormatInfo info;
    if (!src || !dst || !w || !h || !d || !pn_bcn_format_info(nf, &info)) return 0;
    size_t nx = ((size_t)w + 3u) / 4u;
    size_t ny = ((size_t)h + 3u) / 4u;
    size_t s_stride = src_row_bytes ? src_row_bytes : nx * (size_t)info.block_bytes;
    size_t d_stride = dst_row_bytes ? dst_row_bytes : (size_t)w * (size_t)info.bytes_per_pixel;
    if (s_stride < nx * (size_t)info.block_bytes) return 0;
    if (d_stride < (size_t)w * (size_t)info.bytes_per_pixel) return 0;
    if ((size_t)d > SIZE_MAX / ny || ((size_t)d * ny) > SIZE_MAX / s_stride) return 0;
    if ((size_t)d > SIZE_MAX / (size_t)h || ((size_t)d * (size_t)h) > SIZE_MAX / d_stride) return 0;
    size_t src_len = (size_t)d * ny * s_stride;
    size_t dst_len = (size_t)d * (size_t)h * d_stride;
    int ok = pn_bcn_decode_surface(nf, w, h, d, src, src_len, src_row_bytes,
                                   dst, dst_len, dst_row_bytes) ? 1 : 0;
#ifdef TESTLAB_INJECT_BCN
    if (ok) testlab_inject_bcn_corrupt(dst, w, h, d, d_stride, info.bytes_per_pixel);
#endif
    return ok;
}
#endif
