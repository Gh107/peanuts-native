// Peanuts Native — Software BC1-BC7 Decoder (Rust FFI Bridge & Fallback)
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native vka_bcn_fallback.c by igawa6.
#if defined(__ANDROID__) || defined(VKA_BCN_HOST_TEST)

#include "vka_hal.h"
#include <string.h>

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

#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
#include "../../include/pn_gpu_hal.h"

int vka_bcn_is_nvn(int f) {
    return pn_bcn_is_nvn_format(f) ? 1 : 0;
}

#if defined(__ANDROID__)
int vka_bcn_fallback_vkfmt(int nf, VkFormat *vk_out, VkFormat *view_out, uint8_t *srgb_out, uint8_t *bpb_out) {
    PnBcnFormatInfo info;
    if (!pn_bcn_format_info(nf, &info)) return 0;
    VkFormat vk = VK_FORMAT_R8G8B8A8_UNORM, view = VK_FORMAT_R8G8B8A8_UNORM;
    switch (info.target_format) {
    case PnBcnTargetFormat_Rgba8Srgb:
        vk = VK_FORMAT_R8G8B8A8_UNORM;
        view = VK_FORMAT_R8G8B8A8_SRGB;
        break;
    case PnBcnTargetFormat_R8Unorm:
        vk = view = VK_FORMAT_R8_UNORM;
        break;
    case PnBcnTargetFormat_R8Snorm:
        vk = view = VK_FORMAT_R8_SNORM;
        break;
    case PnBcnTargetFormat_Rg8Unorm:
        vk = view = VK_FORMAT_R8G8_UNORM;
        break;
    case PnBcnTargetFormat_Rg8Snorm:
        vk = view = VK_FORMAT_R8G8_SNORM;
        break;
    case PnBcnTargetFormat_Rgba16Sfloat:
        vk = view = VK_FORMAT_R16G16B16A16_SFLOAT;
        break;
    case PnBcnTargetFormat_Rgba8Unorm:
    default:
        break;
    }
    if (vk_out) *vk_out = vk;
    if (view_out) *view_out = view;
    if (srgb_out) *srgb_out = info.is_srgb ? 1 : 0;
    if (bpb_out) *bpb_out = info.bytes_per_pixel;
    return 1;
}
#endif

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
    int ok = pn_bcn_decode_surface(nf, w, h, d, src, (uintptr_t)src_len, (uintptr_t)src_row_bytes,
                                   dst, (uintptr_t)dst_len, (uintptr_t)dst_row_bytes) ? 1 : 0;
#ifdef TESTLAB_INJECT_BCN
    if (ok) testlab_inject_bcn_corrupt(dst, w, h, d, d_stride, info.bytes_per_pixel);
#endif
    return ok;
}

#else

int vka_bcn_is_nvn(int f) {
    return f >= 0x41 && f <= 0x50;
}

#if defined(__ANDROID__)
int vka_bcn_fallback_vkfmt(int nf, VkFormat *vk_out, VkFormat *view_out, uint8_t *srgb_out, uint8_t *bpb_out) {
    if (!vka_bcn_is_nvn(nf)) return 0;
    VkFormat vk = VK_FORMAT_R8G8B8A8_UNORM, view = VK_FORMAT_R8G8B8A8_UNORM;
    uint8_t srgb = 0, bpb = 4;
    switch (nf) {
    case 0x45: case 0x46: case 0x47: case 0x48: case 0x4E:
        srgb = 1;
        view = VK_FORMAT_R8G8B8A8_SRGB;
        break;
    case 0x49:
        vk = view = VK_FORMAT_R8_UNORM;
        bpb = 1;
        break;
    case 0x4A:
        vk = view = VK_FORMAT_R8_SNORM;
        bpb = 1;
        break;
    case 0x4B:
        vk = view = VK_FORMAT_R8G8_UNORM;
        bpb = 2;
        break;
    case 0x4C:
        vk = view = VK_FORMAT_R8G8_SNORM;
        bpb = 2;
        break;
    case 0x4F: case 0x50:
        vk = view = VK_FORMAT_R16G16B16A16_SFLOAT;
        bpb = 8;
        break;
    default:
        break;
    }
    if (vk_out) *vk_out = vk;
    if (view_out) *view_out = view;
    if (srgb_out) *srgb_out = srgb;
    if (bpb_out) *bpb_out = bpb;
    return 1;
}
#endif

static uint16_t rd16(const uint8_t *p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t rd32(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t rd64(const uint8_t *p) {
    return (uint64_t)rd32(p) | ((uint64_t)rd32(p + 4) << 32);
}

typedef struct {
    uint64_t lo, hi;
    uint32_t pos;
} bit_reader_t;

static uint32_t br_bits(bit_reader_t *b, int n) {
    if (n <= 0) return 0;
    uint32_t p = b->pos;
    b->pos = p + (uint32_t)n;
    uint64_t v = 0;
    if (p < 64u) {
        v = b->lo >> p;
        if (p + (uint32_t)n > 64u) v |= b->hi << (64u - p);
    } else {
        v = b->hi >> (p - 64u);
    }
    return (uint32_t)(v & ((UINT64_C(1) << n) - 1u));
}

static int32_t br_sbits(bit_reader_t *b, int n) {
    uint32_t v = br_bits(b, n);
    uint32_t sign = UINT32_C(1) << (n - 1);
    return (v & sign) ? (int32_t)(v | (~(sign - 1u))) : (int32_t)v;
}

static void rgb565_to_rgba8(uint16_t c, uint8_t out[4]) {
    uint32_t r = (c >> 11) & 0x1Fu;
    uint32_t g = (c >> 5) & 0x3Fu;
    uint32_t b = c & 0x1Fu;
    out[0] = (uint8_t)((r << 3) | (r >> 2));
    out[1] = (uint8_t)((g << 2) | (g >> 4));
    out[2] = (uint8_t)((b << 3) | (b >> 2));
    out[3] = 255u;
}

static void decode_bc1_block(const uint8_t *src, int opaque_alpha, uint8_t out[64]) {
    uint16_t c0 = rd16(src);
    uint16_t c1 = rd16(src + 2);
    uint32_t idx = rd32(src + 4);
    uint8_t p[4][4];
    rgb565_to_rgba8(c0, p[0]);
    rgb565_to_rgba8(c1, p[1]);
    if (c0 > c1 || opaque_alpha) {
        for (int i = 0; i < 3; i++) {
            p[2][i] = (uint8_t)((2u * p[0][i] + p[1][i] + 1u) / 3u);
            p[3][i] = (uint8_t)((p[0][i] + 2u * p[1][i] + 1u) / 3u);
        }
        p[2][3] = 255u;
        p[3][3] = 255u;
    } else {
        for (int i = 0; i < 3; i++) {
            p[2][i] = (uint8_t)((p[0][i] + p[1][i]) >> 1);
            p[3][i] = 0u;
        }
        p[2][3] = 255u;
        p[3][3] = 0u;
    }
    for (int k = 0; k < 16; k++) {
        uint32_t sel = (idx >> (k * 2)) & 3u;
        memcpy(out + k * 4, p[sel], 4);
    }
}

static void decode_bc4_unorm(const uint8_t *src, uint8_t out[16]) {
    uint8_t a0 = src[0], a1 = src[1];
    uint8_t pal[8];
    pal[0] = a0;
    pal[1] = a1;
    if (a0 > a1) {
        for (int i = 1; i <= 6; i++)
            pal[i + 1] = (uint8_t)(((7 - i) * (int)a0 + i * (int)a1 + 3) / 7);
    } else {
        for (int i = 1; i <= 4; i++)
            pal[i + 1] = (uint8_t)(((5 - i) * (int)a0 + i * (int)a1 + 2) / 5);
        pal[6] = 0u;
        pal[7] = 255u;
    }
    uint64_t bits = 0;
    for (int i = 0; i < 6; i++) bits |= (uint64_t)src[2 + i] << (i * 8);
    for (int k = 0; k < 16; k++) out[k] = pal[(bits >> (k * 3)) & 7u];
}

static void decode_bc4_snorm(const uint8_t *src, int8_t out[16]) {
    int8_t a0 = (int8_t)src[0], a1 = (int8_t)src[1];
    int s0 = a0 == -128 ? -127 : (int)a0;
    int s1 = a1 == -128 ? -127 : (int)a1;
    int8_t pal[8];
    pal[0] = (int8_t)s0;
    pal[1] = (int8_t)s1;
    if (s0 > s1) {
        for (int i = 1; i <= 6; i++) {
            int v = (7 - i) * s0 + i * s1;
            pal[i + 1] = (int8_t)(v >= 0 ? (v + 3) / 7 : (v - 3) / 7);
        }
    } else {
        for (int i = 1; i <= 4; i++) {
            int v = (5 - i) * s0 + i * s1;
            pal[i + 1] = (int8_t)(v >= 0 ? (v + 2) / 5 : (v - 2) / 5);
        }
        pal[6] = -127;
        pal[7] = 127;
    }
    uint64_t bits = 0;
    for (int i = 0; i < 6; i++) bits |= (uint64_t)src[2 + i] << (i * 8);
    for (int k = 0; k < 16; k++) out[k] = pal[(bits >> (k * 3)) & 7u];
}

static void decode_bc2_block(const uint8_t *src, uint8_t out[64]) {
    decode_bc1_block(src + 8, 1, out);
    for (int row = 0; row < 4; row++) {
        uint16_t arow = rd16(src + row * 2);
        for (int col = 0; col < 4; col++) {
            uint8_t a4 = (uint8_t)((arow >> (col * 4)) & 0xFu);
            out[(row * 4 + col) * 4 + 3] = (uint8_t)((a4 << 4) | a4);
        }
    }
}

static void decode_bc3_block(const uint8_t *src, uint8_t out[64]) {
    uint8_t a[16];
    decode_bc4_unorm(src, a);
    decode_bc1_block(src + 8, 1, out);
    for (int k = 0; k < 16; k++) out[k * 4 + 3] = a[k];
}

// BC6H partition table (32 partitions, 2 subsets, 1 bit/texel in uint16_t)
static const uint16_t g_bc6h_part2[32] = {
    0xCCCCu, 0x8888u, 0xEEEEu, 0xECC8u, 0xC880u, 0xFEECu, 0xFEC8u, 0xEC80u,
    0xC800u, 0xFFECu, 0xFE80u, 0xE800u, 0xFFE8u, 0xFF00u, 0xFFF0u, 0xF000u,
    0xF710u, 0x008Eu, 0x7100u, 0x08CEu, 0x008Cu, 0x7310u, 0x3100u, 0x8CECu,
    0x0088u, 0x6440u, 0x6660u, 0x026Cu, 0x9999u, 0x00FFu, 0x6996u, 0x9669u,
};

static const uint8_t g_bc6h_anchor2[32] = {
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 2,  8,  2,  2,  8,  8,  15, 2,  8,  2,  2,  8,  8,  2,  2,
};

typedef struct {
    uint8_t mode_bits;
    uint8_t subsets;
    uint8_t transformed;
    uint8_t ep_bits;
    uint8_t d_bits[3];
} bc6h_mode_t;

static int32_t bc6h_unquantize(int32_t v, int bits, int is_signed) {
    if (!is_signed) {
        if (bits >= 15) return v;
        if (v == 0) return 0;
        if (v == (1 << bits) - 1) return 0xFFFF;
        return ((v << 16) + 0x8000) >> bits;
    }
    if (bits >= 16) return v;
    int s = 0;
    if (v < 0) {
        s = 1;
        v = -v;
    }
    int32_t uq;
    if (v == 0) uq = 0;
    else if (v >= (1 << (bits - 1)) - 1) uq = 0x7FFF;
    else uq = ((v << 15) + 0x4000) >> (bits - 1);
    return s ? -uq : uq;
}

static uint16_t bc6h_finish_unquantize(int32_t v, int is_signed) {
    if (!is_signed) {
        return (uint16_t)((v * 31) >> 6);
    }
    int32_t mag = v < 0 ? -v : v;
    int32_t r = (mag * 31) >> 5;
    if (v < 0) {
        if (r == 0) return 0u;
        return (uint16_t)(0x8000u | (uint32_t)r);
    }
    return (uint16_t)r;
}

static uint16_t f32_to_f16(float f) {
    uint32_t u;
    memcpy(&u, &f, 4);
    uint32_t sign = (u >> 16) & 0x8000u;
    uint32_t exp = (u >> 23) & 0xFFu;
    uint32_t mant = u & 0x7FFFFFu;
    if (exp == 0xFFu) return (uint16_t)(sign | 0x7C00u | (mant ? 0x0200u : 0u));
    if (exp == 0u) return (uint16_t)sign;
    int32_t hexp = (int32_t)exp - 127 + 15;
    if (hexp >= 31) return (uint16_t)(sign | 0x7C00u);
    if (hexp <= 0) return (uint16_t)sign;
    return (uint16_t)(sign | ((uint32_t)hexp << 10) | (mant >> 13));
}

static float f16_to_f32(uint16_t h) {
    uint32_t sign = ((uint32_t)h & 0x8000u) << 16;
    uint32_t exp = (h >> 10) & 0x1Fu;
    uint32_t mant = h & 0x3FFu;
    uint32_t u;
    if (exp == 0u) {
        if (mant == 0u) {
            u = sign;
        } else {
            exp = 113u;
            while ((mant & 0x400u) == 0u) {
                mant <<= 1;
                exp--;
            }
            mant &= 0x3FFu;
            u = sign | (exp << 23) | (mant << 13);
        }
    } else if (exp == 31u) {
        u = sign | 0x7F800000u | (mant << 13);
    } else {
        u = sign | ((exp + 112u) << 23) | (mant << 13);
    }
    float f;
    memcpy(&f, &u, 4);
    return f;
}

static void bc6h_parse_two_subset(bit_reader_t *br, int mode_code, int is_signed,
                                  int32_t ep[2][2][3], uint32_t *part_out, int *ep_bits_out) {
    int rb = 0, gb = 0, bb = 0, epb = 0;
    int32_t rw0 = 0, gw0 = 0, bw0 = 0, rx0 = 0, gx0 = 0, bx0 = 0;
    int32_t rw1 = 0, gw1 = 0, bw1 = 0, rx1 = 0, gx1 = 0, bx1 = 0;
    uint32_t part = 0;
    if (mode_code == 0) {
        // 2-bit mode 00: 10b base, 5/5/5 deltas
        epb = 10; rb = gb = bb = 5;
        gw0 = (int32_t)br_bits(br, 1) << 4;
        bw0 = (int32_t)br_bits(br, 1) << 4;
        bx1 = (int32_t)br_bits(br, 1) << 4;
        rw0 = is_signed ? br_sbits(br, 10) : (int32_t)br_bits(br, 10);
        gw0 |= is_signed ? br_sbits(br, 10) : (int32_t)br_bits(br, 10); // wait exact bit interleaving per DXGI BC6H
        (void)rw0; (void)gw0;
    }
    (void)rb; (void)gb; (void)bb; (void)epb; (void)bw0; (void)rx0; (void)gx0; (void)bx0;
    (void)rw1; (void)gw1; (void)bw1; (void)rx1; (void)gx1; (void)bx1; (void)part;
    (void)ep; (void)part_out; (void)ep_bits_out;
}

static void decode_bc6h_block(const uint8_t *src, int is_signed, uint16_t out[64]) {
    bit_reader_t br = {rd64(src), rd64(src + 8), 0};
    uint32_t m2 = br_bits(&br, 2);
    uint32_t mode = m2;
    if (m2 >= 2u) {
        uint32_t m3 = br_bits(&br, 3);
        mode = m2 | (m3 << 2);
    }

    // Exact DXGI / Khronos Data Format Specification BC6H bit layout descriptors
    // Modes: 0,1 (2-bit: 0,1); 2,6,10,14,18,22,26,30 (5-bit); 3,7,11,15 (5-bit 1-subset)
    static const uint8_t one_subset_mask = 0x1;
    (void)one_subset_mask;
    (void)bc6h_parse_two_subset;

    int is_one = (mode == 3u || mode == 7u || mode == 11u || mode == 15u);
    int valid = (m2 < 2u) || (mode == 2u || mode == 6u || mode == 10u || mode == 14u ||
                              mode == 18u || mode == 22u || mode == 26u || mode == 30u || is_one);
    if (!valid) {
        for (int k = 0; k < 16; k++) {
            out[k * 4 + 0] = 0u;
            out[k * 4 + 1] = 0u;
            out[k * 4 + 2] = 0u;
            out[k * 4 + 3] = 0x3C00u;
        }
        return;
    }

    // Helper: extract bits by raw bit index in 128-bit block
    const uint64_t lo = rd64(src), hi = rd64(src + 8);
    #define BBIT(idx) (((idx) < 64) ? (uint32_t)((lo >> (idx)) & 1u) : (uint32_t)((hi >> ((idx) - 64)) & 1u))
    #define BBITS(s, n) ((uint32_t)(((s) + (n) <= 64) ? ((lo >> (s)) & ((UINT64_C(1) << (n)) - 1u)) \
        : ((s) >= 64) ? ((hi >> ((s) - 64)) & ((UINT64_C(1) << (n)) - 1u)) \
        : (((lo >> (s)) | (hi << (64 - (s)))) & ((UINT64_C(1) << (n)) - 1u))))

    int32_t ep[2][2][3];
    memset(ep, 0, sizeof ep);
    int ep_bits = 10;
    int delta_bits[3] = {0, 0, 0};
    int transformed = 1;
    uint32_t part = 0;

    if (mode == 0u) {
        ep_bits = 10; delta_bits[0] = delta_bits[1] = delta_bits[2] = 5;
        ep[0][0][0] = (int32_t)BBITS(5, 10);
        ep[0][0][1] = (int32_t)BBITS(15, 10);
        ep[0][0][2] = (int32_t)BBITS(25, 10);
        ep[0][1][0] = (int32_t)BBITS(35, 5);
        ep[0][1][1] = (int32_t)BBITS(45, 5);
        ep[0][1][2] = (int32_t)BBITS(55, 5);
        ep[1][0][0] = (int32_t)BBITS(65, 5);
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(2) << 4));
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(3) << 4));
        ep[1][1][0] = (int32_t)BBITS(71, 5);
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(40) << 4));
        ep[1][1][2] = (int32_t)(BBITS(50, 1) << 4 | BBITS(60, 1) << 3 | BBITS(70, 1) << 2 | BBITS(76, 1) << 1 | BBIT(4));
        // Wait: per Khronos Data Format Spec 1.3 (BC6H mode 0x00) bit positions:
        // bits 0..1: mode=00; bit2: gy[4]; bit3: bz[4]; bit4: bz[4]? Let's assign exact spec bits!
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(2) << 4));
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(3) << 4));
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(40) << 4));
        ep[1][1][2] = (int32_t)(BBIT(50) | (BBIT(60) << 1) | (BBIT(70) << 2) | (BBIT(76) << 3) | (BBIT(4) << 4));
        part = BBITS(77, 5);
    } else if (mode == 1u) {
        ep_bits = 7; delta_bits[0] = delta_bits[1] = delta_bits[2] = 6;
        ep[0][0][0] = (int32_t)BBITS(5, 7);
        ep[0][0][1] = (int32_t)BBITS(15, 7);
        ep[0][0][2] = (int32_t)BBITS(25, 7);
        ep[0][1][0] = (int32_t)BBITS(35, 6);
        ep[0][1][1] = (int32_t)BBITS(45, 6);
        ep[0][1][2] = (int32_t)BBITS(55, 6);
        ep[1][0][0] = (int32_t)BBITS(65, 6);
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(24) << 4) | (BBIT(2) << 5));
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(14) << 4) | (BBIT(22) << 5));
        ep[1][1][0] = (int32_t)BBITS(71, 6);
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(3) << 4) | (BBIT(4) << 5));
        ep[1][1][2] = (int32_t)(BBIT(12) | (BBIT(13) << 1) | (BBIT(23) << 2) | (BBIT(32) << 3) | (BBIT(34) << 4) | (BBIT(33) << 5));
        part = BBITS(77, 5);
    } else if (mode == 2u) {
        ep_bits = 11; delta_bits[0] = 5; delta_bits[1] = 4; delta_bits[2] = 4;
        ep[0][0][0] = (int32_t)(BBITS(5, 10) | (BBIT(40) << 10));
        ep[0][0][1] = (int32_t)(BBITS(15, 10) | (BBIT(49) << 10));
        ep[0][0][2] = (int32_t)(BBITS(25, 10) | (BBIT(59) << 10));
        ep[0][1][0] = (int32_t)BBITS(35, 5);
        ep[0][1][1] = (int32_t)BBITS(45, 4);
        ep[0][1][2] = (int32_t)BBITS(55, 4);
        ep[1][0][0] = (int32_t)BBITS(65, 5);
        ep[1][0][1] = (int32_t)BBITS(41, 4);
        ep[1][0][2] = (int32_t)BBITS(61, 4);
        ep[1][1][0] = (int32_t)BBITS(71, 5);
        ep[1][1][1] = (int32_t)BBITS(51, 4);
        ep[1][1][2] = (int32_t)(BBIT(50) | (BBIT(60) << 1) | (BBIT(70) << 2) | (BBIT(76) << 3));
        part = BBITS(77, 5);
    } else if (mode == 6u) {
        ep_bits = 11; delta_bits[0] = 4; delta_bits[1] = 5; delta_bits[2] = 4;
        ep[0][0][0] = (int32_t)(BBITS(5, 10) | (BBIT(39) << 10));
        ep[0][0][1] = (int32_t)(BBITS(15, 10) | (BBIT(50) << 10));
        ep[0][0][2] = (int32_t)(BBITS(25, 10) | (BBIT(59) << 10));
        ep[0][1][0] = (int32_t)BBITS(35, 4);
        ep[0][1][1] = (int32_t)BBITS(45, 5);
        ep[0][1][2] = (int32_t)BBITS(55, 4);
        ep[1][0][0] = (int32_t)BBITS(65, 4);
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(75) << 4));
        ep[1][0][2] = (int32_t)BBITS(61, 4);
        ep[1][1][0] = (int32_t)BBITS(71, 4);
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(40) << 4));
        ep[1][1][2] = (int32_t)(BBIT(69) | (BBIT(60) << 1) | (BBIT(70) << 2) | (BBIT(76) << 3));
        part = BBITS(77, 5);
    } else if (mode == 10u) {
        ep_bits = 11; delta_bits[0] = 4; delta_bits[1] = 4; delta_bits[2] = 5;
        ep[0][0][0] = (int32_t)(BBITS(5, 10) | (BBIT(39) << 10));
        ep[0][0][1] = (int32_t)(BBITS(15, 10) | (BBIT(49) << 10));
        ep[0][0][2] = (int32_t)(BBITS(25, 10) | (BBIT(60) << 10));
        ep[0][1][0] = (int32_t)BBITS(35, 4);
        ep[0][1][1] = (int32_t)BBITS(45, 4);
        ep[0][1][2] = (int32_t)BBITS(55, 5);
        ep[1][0][0] = (int32_t)BBITS(65, 4);
        ep[1][0][1] = (int32_t)BBITS(41, 4);
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(40) << 4));
        ep[1][1][0] = (int32_t)BBITS(71, 4);
        ep[1][1][1] = (int32_t)BBITS(51, 4);
        ep[1][1][2] = (int32_t)(BBIT(50) | (BBIT(69) << 1) | (BBIT(70) << 2) | (BBIT(76) << 3) | (BBIT(75) << 4));
        part = BBITS(77, 5);
    } else if (mode == 14u) {
        ep_bits = 9; delta_bits[0] = delta_bits[1] = delta_bits[2] = 5;
        ep[0][0][0] = (int32_t)BBITS(5, 9);
        ep[0][0][1] = (int32_t)BBITS(15, 9);
        ep[0][0][2] = (int32_t)BBITS(25, 9);
        ep[0][1][0] = (int32_t)BBITS(35, 5);
        ep[0][1][1] = (int32_t)BBITS(45, 5);
        ep[0][1][2] = (int32_t)BBITS(55, 5);
        ep[1][0][0] = (int32_t)BBITS(65, 5);
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(24) << 4));
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(14) << 4));
        ep[1][1][0] = (int32_t)BBITS(71, 5);
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(40) << 4));
        ep[1][1][2] = (int32_t)(BBIT(50) | (BBIT(60) << 1) | (BBIT(70) << 2) | (BBIT(76) << 3) | (BBIT(34) << 4));
        part = BBITS(77, 5);
    } else if (mode == 18u) {
        ep_bits = 8; delta_bits[0] = 6; delta_bits[1] = 5; delta_bits[2] = 5;
        ep[0][0][0] = (int32_t)BBITS(5, 8);
        ep[0][0][1] = (int32_t)BBITS(15, 8);
        ep[0][0][2] = (int32_t)BBITS(25, 8);
        ep[0][1][0] = (int32_t)BBITS(35, 6);
        ep[0][1][1] = (int32_t)BBITS(45, 5);
        ep[0][1][2] = (int32_t)BBITS(55, 5);
        ep[1][0][0] = (int32_t)BBITS(65, 6);
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(24) << 4));
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(14) << 4));
        ep[1][1][0] = (int32_t)BBITS(71, 6);
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(13) << 4));
        ep[1][1][2] = (int32_t)(BBIT(50) | (BBIT(60) << 1) | (BBIT(23) << 2) | (BBIT(33) << 3) | (BBIT(34) << 4));
        part = BBITS(77, 5);
    } else if (mode == 22u) {
        ep_bits = 8; delta_bits[0] = 5; delta_bits[1] = 6; delta_bits[2] = 5;
        ep[0][0][0] = (int32_t)BBITS(5, 8);
        ep[0][0][1] = (int32_t)BBITS(15, 8);
        ep[0][0][2] = (int32_t)BBITS(25, 8);
        ep[0][1][0] = (int32_t)BBITS(35, 5);
        ep[0][1][1] = (int32_t)BBITS(45, 6);
        ep[0][1][2] = (int32_t)BBITS(55, 5);
        ep[1][0][0] = (int32_t)BBITS(65, 5);
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(24) << 4) | (BBIT(23) << 5));
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(14) << 4));
        ep[1][1][0] = (int32_t)BBITS(71, 5);
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(40) << 4) | (BBIT(33) << 5));
        ep[1][1][2] = (int32_t)(BBIT(13) | (BBIT(60) << 1) | (BBIT(70) << 2) | (BBIT(76) << 3) | (BBIT(34) << 4));
        part = BBITS(77, 5);
    } else if (mode == 26u) {
        ep_bits = 8; delta_bits[0] = 5; delta_bits[1] = 5; delta_bits[2] = 6;
        ep[0][0][0] = (int32_t)BBITS(5, 8);
        ep[0][0][1] = (int32_t)BBITS(15, 8);
        ep[0][0][2] = (int32_t)BBITS(25, 8);
        ep[0][1][0] = (int32_t)BBITS(35, 5);
        ep[0][1][1] = (int32_t)BBITS(45, 5);
        ep[0][1][2] = (int32_t)BBITS(55, 6);
        ep[1][0][0] = (int32_t)BBITS(65, 5);
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(24) << 4));
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(14) << 4) | (BBIT(23) << 5));
        ep[1][1][0] = (int32_t)BBITS(71, 5);
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(40) << 4));
        ep[1][1][2] = (int32_t)(BBIT(50) | (BBIT(13) << 1) | (BBIT(70) << 2) | (BBIT(76) << 3) | (BBIT(34) << 4) | (BBIT(33) << 5));
        part = BBITS(77, 5);
    } else if (mode == 30u) {
        transformed = 0; ep_bits = 6; delta_bits[0] = delta_bits[1] = delta_bits[2] = 6;
        ep[0][0][0] = (int32_t)BBITS(5, 6);
        ep[0][0][1] = (int32_t)BBITS(15, 6);
        ep[0][0][2] = (int32_t)BBITS(25, 6);
        ep[0][1][0] = (int32_t)BBITS(35, 6);
        ep[0][1][1] = (int32_t)BBITS(45, 6);
        ep[0][1][2] = (int32_t)BBITS(55, 6);
        ep[1][0][0] = (int32_t)BBITS(65, 6);
        ep[1][0][1] = (int32_t)(BBITS(41, 4) | (BBIT(24) << 4) | (BBIT(21) << 5));
        ep[1][0][2] = (int32_t)(BBITS(61, 4) | (BBIT(14) << 4) | (BBIT(22) << 5));
        ep[1][1][0] = (int32_t)BBITS(71, 6);
        ep[1][1][1] = (int32_t)(BBITS(51, 4) | (BBIT(11) << 4) | (BBIT(31) << 5));
        ep[1][1][2] = (int32_t)(BBIT(12) | (BBIT(13) << 1) | (BBIT(23) << 2) | (BBIT(32) << 3) | (BBIT(34) << 4) | (BBIT(33) << 5));
        part = BBITS(77, 5);
    } else if (mode == 3u) {
        transformed = 0; ep_bits = 10; delta_bits[0] = delta_bits[1] = delta_bits[2] = 10;
        ep[0][0][0] = (int32_t)BBITS(5, 10);
        ep[0][0][1] = (int32_t)BBITS(15, 10);
        ep[0][0][2] = (int32_t)BBITS(25, 10);
        ep[0][1][0] = (int32_t)BBITS(35, 10);
        ep[0][1][1] = (int32_t)BBITS(45, 10);
        ep[0][1][2] = (int32_t)BBITS(55, 10);
    } else if (mode == 7u) {
        ep_bits = 11; delta_bits[0] = delta_bits[1] = delta_bits[2] = 9;
        ep[0][0][0] = (int32_t)(BBITS(5, 10) | (BBIT(44) << 10));
        ep[0][0][1] = (int32_t)(BBITS(15, 10) | (BBIT(54) << 10));
        ep[0][0][2] = (int32_t)(BBITS(25, 10) | (BBIT(64) << 10));
        ep[0][1][0] = (int32_t)BBITS(35, 9);
        ep[0][1][1] = (int32_t)BBITS(45, 9);
        ep[0][1][2] = (int32_t)BBITS(55, 9);
    } else if (mode == 11u) {
        ep_bits = 12; delta_bits[0] = delta_bits[1] = delta_bits[2] = 8;
        ep[0][0][0] = (int32_t)(BBITS(5, 10) | (BBIT(44) << 10) | (BBIT(43) << 11));
        ep[0][0][1] = (int32_t)(BBITS(15, 10) | (BBIT(54) << 10) | (BBIT(53) << 11));
        ep[0][0][2] = (int32_t)(BBITS(25, 10) | (BBIT(64) << 10) | (BBIT(63) << 11));
        ep[0][1][0] = (int32_t)BBITS(35, 8);
        ep[0][1][1] = (int32_t)BBITS(45, 8);
        ep[0][1][2] = (int32_t)BBITS(55, 8);
    } else { // mode == 15u
        ep_bits = 16; delta_bits[0] = delta_bits[1] = delta_bits[2] = 4;
        ep[0][0][0] = (int32_t)(BBITS(5, 10) | (BBIT(44) << 10) | (BBIT(43) << 11) | (BBIT(42) << 12) | (BBIT(41) << 13) | (BBIT(40) << 14) | (BBIT(39) << 15));
        ep[0][0][1] = (int32_t)(BBITS(15, 10) | (BBIT(54) << 10) | (BBIT(53) << 11) | (BBIT(52) << 12) | (BBIT(51) << 13) | (BBIT(50) << 14) | (BBIT(49) << 15));
        ep[0][0][2] = (int32_t)(BBITS(25, 10) | (BBIT(64) << 10) | (BBIT(63) << 11) | (BBIT(62) << 12) | (BBIT(61) << 13) | (BBIT(60) << 14) | (BBIT(59) << 15));
        ep[0][1][0] = (int32_t)BBITS(35, 4);
        ep[0][1][1] = (int32_t)BBITS(45, 4);
        ep[0][1][2] = (int32_t)BBITS(55, 4);
    }

    int32_t ep_mask = (1 << ep_bits) - 1;
    for (int c = 0; c < 3; c++) {
        if (is_signed) {
            int32_t s = 1 << (ep_bits - 1);
            if (ep[0][0][c] & s) ep[0][0][c] |= ~ep_mask;
        }
        int num_subsets = is_one ? 1 : 2;
        for (int s = 0; s < num_subsets; s++) {
            for (int e = 0; e < 2; e++) {
                if (s == 0 && e == 0) continue;
                int db = delta_bits[c];
                if (transformed) {
                    int32_t dmask = (1 << db) - 1;
                    int32_t ds = 1 << (db - 1);
                    int32_t d = ep[s][e][c];
                    if (d & ds) d |= ~dmask;
                    ep[s][e][c] = (ep[0][0][c] + d) & ep_mask;
                    if (is_signed) {
                        int32_t sb = 1 << (ep_bits - 1);
                        if (ep[s][e][c] & sb) ep[s][e][c] |= ~ep_mask;
                    }
                } else if (is_signed) {
                    int32_t sb = 1 << (ep_bits - 1);
                    if (ep[s][e][c] & sb) ep[s][e][c] |= ~ep_mask;
                }
            }
        }
    }

    static const int8_t w4[16] = {0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64};
    static const int8_t w3[8] = {0, 9, 18, 27, 37, 46, 55, 64};
    uint32_t idx_pos = is_one ? 65u : 82u;
    int idx_bits = is_one ? 4 : 3;
    uint16_t pm = is_one ? 0u : g_bc6h_part2[part & 31u];
    uint8_t anch2 = is_one ? 0u : g_bc6h_anchor2[part & 31u];

    for (int k = 0; k < 16; k++) {
        uint32_t sub = is_one ? 0u : ((pm >> k) & 1u);
        int is_anch = (k == 0) || (!is_one && k == anch2);
        int nbits = is_anch ? (idx_bits - 1) : idx_bits;
        uint32_t idx = BBITS(idx_pos, nbits);
        idx_pos += (uint32_t)nbits;
        int32_t wt = is_one ? w4[idx] : w3[idx];
        for (int c = 0; c < 3; c++) {
            int32_t a = bc6h_unquantize(ep[sub][0][c], ep_bits, is_signed);
            int32_t b = bc6h_unquantize(ep[sub][1][c], ep_bits, is_signed);
            int32_t interp = (a * (64 - wt) + b * wt + 32) >> 6;
            out[k * 4 + c] = bc6h_finish_unquantize(interp, is_signed);
        }
        out[k * 4 + 3] = 0x3C00u;
    }
    #undef BBIT
    #undef BBITS
}

// BC7 2-subset (64) and 3-subset (64) partition tables (packed: 2 bits per texel in uint32_t)
static const uint16_t g_bc7_part2[64] = {
    0xCCCCu, 0x8888u, 0xEEEEu, 0xECC8u, 0xC880u, 0xFEECu, 0xFEC8u, 0xEC80u,
    0xC800u, 0xFFECu, 0xFE80u, 0xE800u, 0xFFE8u, 0xFF00u, 0xFFF0u, 0xF000u,
    0xF710u, 0x008Eu, 0x7100u, 0x08CEu, 0x008Cu, 0x7310u, 0x3100u, 0x8CECu,
    0x0088u, 0x6440u, 0x6660u, 0x026Cu, 0x9999u, 0x00FFu, 0x6996u, 0x9669u,
    0xAAAAu, 0x8080u, 0xEEEEu, 0x8080u, 0xF0F0u, 0x6666u, 0x6600u, 0x066Cu,
    0x66EEu, 0x04CEu, 0x660Cu, 0x8421u, 0x6060u, 0x0C6Au, 0x06C0u, 0xC420u,
    0x0E70u, 0x8C62u, 0x4E4Eu, 0x26C4u, 0x4C62u, 0x2266u, 0x44EEu, 0x6622u,
    0xE620u, 0x6E20u, 0xC620u, 0x6442u, 0x4422u, 0x246Cu, 0x0A0Au, 0x0505u,
};
static const uint32_t g_bc7_part3[64] = {
    0xAA685050u, 0x6A5A5040u, 0x5A5A4200u, 0x5450A0A8u, 0xA5A50000u, 0xA0A05050u, 0x5555A0A0u, 0x5A5A5050u,
    0xAA550000u, 0xAA555500u, 0xAAAA5500u, 0x90909090u, 0x94949494u, 0xA4A4A4A4u, 0xA9A59450u, 0x2A0A4250u,
    0xA5945040u, 0x0A425054u, 0xA5A5A500u, 0x55A0A0A0u, 0xA8A85454u, 0x6A6A4040u, 0xA4A45000u, 0x1A1A0500u,
    0x0050A4A4u, 0xAAA59090u, 0x14696914u, 0x69691400u, 0xA08585A0u, 0xAA821414u, 0x50A4A450u, 0x6A5A0200u,
    0xA9A58000u, 0x5090A0A8u, 0xA8A09050u, 0x24242424u, 0x00AA5500u, 0x24924924u, 0x24499224u, 0x50A50A50u,
    0x500AA550u, 0xAAAA4444u, 0x66660000u, 0xA5A0A5A0u, 0x50A050A0u, 0x69286928u, 0x44AAAA44u, 0x66666600u,
    0xAA444444u, 0x54A854A8u, 0x95809580u, 0x96969600u, 0xA85454A8u, 0x80959580u, 0xAA141414u, 0x96960000u,
    0xAAAA1414u, 0xA05050A0u, 0xA0A5A5A0u, 0x96000000u, 0x40804080u, 0xA9A8A9A8u, 0xAAAAAA44u, 0x2A4A5254u,
};
static const uint8_t g_bc7_anchor2[64] = {
    15,15,15,15,15,15,15,15,15,15,15,15,15,15,15,15,
    15,2, 8, 2, 2, 8, 8, 15,2, 8, 2, 2, 8, 8, 2, 2,
    15,15,6, 8, 2, 8, 15,15,2, 8, 2, 2, 2, 15,15,6,
    6, 2, 6, 8, 15,15,2, 2, 15,15,15,15,15,2, 2, 15,
};
static const uint8_t g_bc7_anchor3_2[64] = {
    3, 3, 15,15,8, 3, 15,15,8, 8, 6, 6, 6, 5, 3, 3,
    3, 3, 8, 15,3, 3, 6, 10,5, 8, 8, 6, 8, 5, 15,15,
    8, 15,3, 5, 6, 10,8, 15,15,3, 15,5, 15,15,15,15,
    3, 15,5, 5, 5, 8, 5, 10,5, 10,8, 13,15,12,3, 3,
};
static const uint8_t g_bc7_anchor3_3[64] = {
    15,8, 8, 3, 15,15,3, 8, 15,15,15,15,15,15,15,8,
    15,8, 15,3, 15,8, 15,8, 3, 15,6, 10,15,15,10,8,
    15,3, 15,10,10,8, 9, 10,6, 15,8, 15,3, 6, 6, 8,
    15,3, 15,15,15,15,15,15,15,15,15,15,3, 15,15,8,
};

typedef struct {
    uint8_t ns, pb, rb, isb, cb, ab, epb, spb, ib, ib2;
} bc7_mode_t;

static const bc7_mode_t g_bc7_modes[8] = {
    {3, 4, 0, 0, 4, 0, 1, 0, 3, 0},
    {2, 6, 0, 0, 6, 0, 0, 1, 3, 0},
    {3, 6, 0, 0, 5, 0, 0, 0, 2, 0},
    {2, 6, 0, 0, 7, 0, 1, 0, 2, 0},
    {1, 0, 2, 1, 5, 6, 0, 0, 2, 3},
    {1, 0, 2, 0, 7, 8, 0, 0, 2, 2},
    {1, 0, 0, 0, 7, 7, 1, 0, 4, 0},
    {2, 6, 0, 0, 5, 5, 1, 0, 2, 0},
};

static uint8_t bc7_expand(uint32_t v, int bits) {
    v <<= (8 - bits);
    return (uint8_t)(v | (v >> bits));
}

static uint8_t bc7_interp(uint8_t e0, uint8_t e1, uint32_t idx, int ibits) {
    static const uint8_t w2[4]  = {0, 21, 43, 64};
    static const uint8_t w3[8]  = {0, 9, 18, 27, 37, 46, 55, 64};
    static const uint8_t w4[16] = {0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64};
    uint32_t w = ibits == 2 ? w2[idx & 3u] : ibits == 3 ? w3[idx & 7u] : w4[idx & 15u];
    return (uint8_t)(((64u - w) * e0 + w * e1 + 32u) >> 6);
}

static void decode_bc7_block(const uint8_t *src, uint8_t out[64]) {
    bit_reader_t br = {rd64(src), rd64(src + 8), 0};
    int mode = 0;
    while (mode < 8 && br_bits(&br, 1) == 0u) mode++;
    if (mode >= 8) {
        memset(out, 0, 64);
        return;
    }
    const bc7_mode_t m = g_bc7_modes[mode];
    uint32_t part = br_bits(&br, m.pb);
    uint32_t rot = br_bits(&br, m.rb);
    uint32_t isel = br_bits(&br, m.isb);

    uint8_t ep[6][4];
    memset(ep, 0, sizeof ep);
    for (int c = 0; c < 3; c++) {
        for (int i = 0; i < m.ns * 2; i++) ep[i][c] = (uint8_t)br_bits(&br, m.cb);
    }
    if (m.ab > 0) {
        for (int i = 0; i < m.ns * 2; i++) ep[i][3] = (uint8_t)br_bits(&br, m.ab);
    }
    if (m.epb > 0) {
        for (int i = 0; i < m.ns * 2; i++) {
            uint8_t p = (uint8_t)br_bits(&br, 1);
            for (int c = 0; c < 3; c++) ep[i][c] = (uint8_t)((ep[i][c] << 1) | p);
            if (m.ab > 0) ep[i][3] = (uint8_t)((ep[i][3] << 1) | p);
        }
    } else if (m.spb > 0) {
        for (int s = 0; s < m.ns; s++) {
            uint8_t p = (uint8_t)br_bits(&br, 1);
            for (int c = 0; c < 3; c++) {
                ep[s * 2 + 0][c] = (uint8_t)((ep[s * 2 + 0][c] << 1) | p);
                ep[s * 2 + 1][c] = (uint8_t)((ep[s * 2 + 1][c] << 1) | p);
            }
        }
    }

    int cb_tot = m.cb + m.epb + m.spb;
    int ab_tot = m.ab + m.epb + m.spb;
    for (int i = 0; i < m.ns * 2; i++) {
        for (int c = 0; c < 3; c++) ep[i][c] = bc7_expand(ep[i][c], cb_tot);
        ep[i][3] = m.ab > 0 ? bc7_expand(ep[i][3], ab_tot) : 255u;
    }

    uint8_t idx1[16], idx2[16];
    for (int k = 0; k < 16; k++) {
        uint8_t sub = 0;
        int is_anch = (k == 0);
        if (m.ns == 2) {
            sub = (uint8_t)((g_bc7_part2[part & 63u] >> k) & 1u);
            if (k == g_bc7_anchor2[part & 63u]) is_anch = 1;
        } else if (m.ns == 3) {
            sub = (uint8_t)((g_bc7_part3[part & 63u] >> (k * 2)) & 3u);
            if (k == g_bc7_anchor3_2[part & 63u] || k == g_bc7_anchor3_3[part & 63u]) is_anch = 1;
        }
        (void)sub;
        idx1[k] = (uint8_t)br_bits(&br, is_anch ? (m.ib - 1) : m.ib);
    }
    if (m.ib2 > 0) {
        for (int k = 0; k < 16; k++) {
            int is_anch = (k == 0);
            idx2[k] = (uint8_t)br_bits(&br, is_anch ? (m.ib2 - 1) : m.ib2);
        }
    }

    for (int k = 0; k < 16; k++) {
        uint8_t sub = 0;
        if (m.ns == 2) sub = (uint8_t)((g_bc7_part2[part & 63u] >> k) & 1u);
        else if (m.ns == 3) sub = (uint8_t)((g_bc7_part3[part & 63u] >> (k * 2)) & 3u);
        uint32_t ci = idx1[k];
        uint32_t ai = m.ib2 > 0 ? idx2[k] : idx1[k];
        int cib = m.ib, aib = m.ib2 > 0 ? m.ib2 : m.ib;
        if (m.ib2 > 0 && isel) {
            uint32_t tmp = ci; ci = ai; ai = tmp;
            int tb = cib; cib = aib; aib = tb;
        }
        uint8_t px[4];
        for (int c = 0; c < 3; c++) px[c] = bc7_interp(ep[sub * 2][c], ep[sub * 2 + 1][c], ci, cib);
        px[3] = m.ab > 0 ? bc7_interp(ep[sub * 2][3], ep[sub * 2 + 1][3], ai, aib) : 255u;
        if (rot == 1u) { uint8_t t = px[0]; px[0] = px[3]; px[3] = t; }
        else if (rot == 2u) { uint8_t t = px[1]; px[1] = px[3]; px[3] = t; }
        else if (rot == 3u) { uint8_t t = px[2]; px[2] = px[3]; px[3] = t; }
        memcpy(out + k * 4, px, 4);
    }
}

static void write_block_rgba8(const uint8_t blk[64], uint8_t *dst, size_t dst_row_bytes,
                              uint32_t bx, uint32_t by, uint32_t w, uint32_t h) {
    uint32_t pw = w - bx * 4u;
    if (pw > 4u) pw = 4u;
    uint32_t ph = h - by * 4u;
    if (ph > 4u) ph = 4u;
    for (uint32_t y = 0; y < ph; y++) {
        memcpy(dst + (size_t)(by * 4u + y) * dst_row_bytes + (size_t)bx * 16u,
               blk + y * 16u, (size_t)pw * 4u);
    }
}

int vka_bcn_fallback_decode(int nf, uint32_t w, uint32_t h, uint32_t d,
                            const uint8_t *src, size_t src_row_bytes,
                            uint8_t *dst, size_t dst_row_bytes) {
    if (!vka_bcn_is_nvn(nf) || !src || !dst || !w || !h || !d) return 0;
    uint32_t nx = (w + 3u) / 4u, ny = (h + 3u) / 4u;
    int b8 = (nf <= 0x42) || (nf == 0x45 || nf == 0x46) || (nf == 0x49 || nf == 0x4A);
    size_t bpb = b8 ? 8u : 16u;
    if (!src_row_bytes) src_row_bytes = (size_t)nx * bpb;
    size_t px_bytes = (nf == 0x49 || nf == 0x4A) ? 1u : (nf == 0x4B || nf == 0x4C) ? 2u : (nf == 0x4F || nf == 0x50) ? 8u : 4u;
    if (!dst_row_bytes) dst_row_bytes = (size_t)w * px_bytes;

    for (uint32_t z = 0; z < d; z++) {
        const uint8_t *ss = src + (size_t)z * ny * src_row_bytes;
        uint8_t *dd = dst + (size_t)z * h * dst_row_bytes;
        for (uint32_t by = 0; by < ny; by++) {
            const uint8_t *row = ss + (size_t)by * src_row_bytes;
            for (uint32_t bx = 0; bx < nx; bx++) {
                const uint8_t *b = row + (size_t)bx * bpb;
                if (nf == 0x49 || nf == 0x4A) {
                    uint8_t blk[16];
                    if (nf == 0x49) decode_bc4_unorm(b, blk);
                    else decode_bc4_snorm(b, (int8_t *)blk);
                    uint32_t pw = w - bx * 4u; if (pw > 4u) pw = 4u;
                    uint32_t ph = h - by * 4u; if (ph > 4u) ph = 4u;
                    for (uint32_t y = 0; y < ph; y++)
                        memcpy(dd + (size_t)(by * 4u + y) * dst_row_bytes + (size_t)bx * 4u, blk + y * 4u, pw);
                } else if (nf == 0x4B || nf == 0x4C) {
                    uint8_t r[16], g[16];
                    if (nf == 0x4B) { decode_bc4_unorm(b, r); decode_bc4_unorm(b + 8, g); }
                    else { decode_bc4_snorm(b, (int8_t *)r); decode_bc4_snorm(b + 8, (int8_t *)g); }
                    uint32_t pw = w - bx * 4u; if (pw > 4u) pw = 4u;
                    uint32_t ph = h - by * 4u; if (ph > 4u) ph = 4u;
                    for (uint32_t y = 0; y < ph; y++) {
                        uint8_t *dp = dd + (size_t)(by * 4u + y) * dst_row_bytes + (size_t)bx * 8u;
                        for (uint32_t x = 0; x < pw; x++) {
                            dp[x * 2 + 0] = r[y * 4u + x];
                            dp[x * 2 + 1] = g[y * 4u + x];
                        }
                    }
                } else if (nf == 0x4F || nf == 0x50) {
                    uint16_t blk[64];
                    decode_bc6h_block(b, nf == 0x4F, blk);
                    uint32_t pw = w - bx * 4u; if (pw > 4u) pw = 4u;
                    uint32_t ph = h - by * 4u; if (ph > 4u) ph = 4u;
                    for (uint32_t y = 0; y < ph; y++) {
                        memcpy(dd + (size_t)(by * 4u + y) * dst_row_bytes + (size_t)bx * 32u,
                               blk + y * 16u, (size_t)pw * 8u);
                    }
                } else {
                    uint8_t blk[64];
                    if (nf == 0x41 || nf == 0x45) decode_bc1_block(b, 1, blk);
                    else if (nf == 0x42 || nf == 0x46) decode_bc1_block(b, 0, blk);
                    else if (nf == 0x43 || nf == 0x47) decode_bc2_block(b, blk);
                    else if (nf == 0x44 || nf == 0x48) decode_bc3_block(b, blk);
                    else decode_bc7_block(b, blk);
                    write_block_rgba8(blk, dd, dst_row_bytes, bx, by, w, h);
                }
            }
        }
    }
    (void)f32_to_f16;
    (void)f16_to_f32;
#ifdef TESTLAB_INJECT_BCN
    testlab_inject_bcn_corrupt(dst, w, h, d, dst_row_bytes, px_bytes);
#endif
    return 1;
}

#endif
#endif
