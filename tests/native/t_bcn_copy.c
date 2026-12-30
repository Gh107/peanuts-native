// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
#include <assert.h>
#include <stdint.h>
#include <string.h>
#include "pn_texture.h"

int main(void) {
    /* BC1, two blocks (red, blue) and 16 bytes of padding per row; two slices 48 bytes apart */
    uint8_t src[96];
    memset(src, 0xEE, sizeof src);
    const uint8_t red[8] = {0x00, 0xF8, 0x1F, 0x00, 0, 0, 0, 0},
                  blue[8] = {0x00, 0xF8, 0x1F, 0x00, 0x55, 0x55, 0x55, 0x55};
    memcpy(src, red, 8);
    memcpy(src + 8, blue, 8);
    memcpy(src + 48, blue, 8);
    memcpy(src + 56, red, 8);
    /* a 6x3 level (the copy clamped to it): 7 texels a row so the spare one must stay */
    uint8_t dst[2][3 * 28];
    memset(dst, 0xAA, sizeof dst);
    for (int z = 0; z < 2; z++)
        assert(pn_bcn_decode_pitched(0x42, 6, 3, 1, src + z * 48, 32, dst[z], 28) == 1);
    for (int y = 0; y < 3; y++) {
        const uint8_t *a = dst[0] + y * 28, *b = dst[1] + y * 28;
        assert(a[0] == 255 && a[1] == 0 && a[2] == 0 && a[3] == 255);
        assert(a[20] == 0 && a[21] == 0 && a[22] == 255 && a[23] == 255);
        assert(a[24] == 0xAA && a[27] == 0xAA);
        assert(b[0] == 0 && b[2] == 255 && b[16] == 255 && b[18] == 0);
    }
    return 0;
}
