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
void testlab_inject_bcn_corrupt(uint8_t *dst, uint32_t w, uint32_t h, uint32_t d,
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
    if (!pn_bcn_decode_pitched(nf, w, h, d, src, src_row_bytes, dst, dst_row_bytes)) return 0;
#ifdef TESTLAB_INJECT_BCN
    PnBcnFormatInfo info;
    if (pn_bcn_format_info(nf, &info)) {
        size_t pitch = dst_row_bytes ? dst_row_bytes : (size_t)w * info.bytes_per_pixel;
        testlab_inject_bcn_corrupt(dst, w, h, d, pitch, info.bytes_per_pixel);
    }
#endif
    return 1;
}
#endif
