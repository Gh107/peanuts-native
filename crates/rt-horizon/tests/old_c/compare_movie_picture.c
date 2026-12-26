// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/movie_picture.rs against the C it was ported from (old_movie_picture.h): every colour format's layout, the bytes a picture needs, and the crop of random
// pictures as NV12, from buffers of the right size, longer ones and ones cut short. Each buffer lies at the end of a heap block of its own size, so that a build with
// -fsanitize=address sees a read past it. The one wanted difference: with an odd stride the old C read the last chroma byte of an odd crop past the buffer; the port has 128
// there, so such a picture is compared without that byte. Built and run by tests/test_movie_picture_old_c.py; with an argument it also says how long a 1080p picture takes.
#include "old_movie_picture.h"
#include "pn_horizon.h"
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

_Static_assert(sizeof(nx_yuv_layout) == sizeof(PnHzYuvLayout), "the same seven fields");
_Static_assert(NXYUV_I420 == PN_HZ_YUV_I420 && NXYUV_NV12 == PN_HZ_YUV_NV12 && NXYUV_NV21 == PN_HZ_YUV_NV21, "the same layouts");
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
#define R(n) ((int)(rnd() % (unsigned)(n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)
static double now(void) { struct timespec t; timespec_get(&t, TIME_UTC); return (double)t.tv_sec * 1e3 + (double)t.tv_nsec / 1e6; }

int main(int argc, char **argv) {
    (void)argv;
    static const int formats[] = {19, 20, 21, 39, 0x7f420888, 0x7fa30c04, 0x7fa30c00, 0x7f000789, 0, -1};
    for (size_t i = 0; i < sizeof formats / sizeof *formats; i++) SAME(nx_yuv_kind(formats[i]) == pn_hz_movie_yuv_kind(formats[i]), "format %#x", formats[i]);
    for (int f = -70000; f < 70000; f++) SAME(nx_yuv_kind(f) == pn_hz_movie_yuv_kind(f), "format %#x", f);
    long pictures = 0, refused = 0, past = 0;
    for (int i = 0; i < 300000; i++) {
        nx_yuv_layout o; o.kind = 1 + R(3);
        o.stride = 1 + R(70); if (R(4)) o.stride = (o.stride + 1) & ~1;
        o.slice = 1 + R(40); o.cl = R(4) ? 0 : R(o.stride); o.ct = R(4) ? 0 : R(o.slice);
        o.cw = 1 + R(o.stride - o.cl); if (R(2)) o.cw = o.stride - o.cl;
        o.ch = 1 + R(o.slice - o.ct); if (R(2)) o.ch = o.slice - o.ct;
        if (!R(20)) o.cw = o.stride - o.cl + 1;   // a crop that does not fit
        PnHzYuvLayout l; memcpy(&l, &o, sizeof l);
        size_t need = nx_yuv_bytes(&o);
        if (o.cw <= o.stride - o.cl) SAME(need == pn_hz_movie_yuv_bytes(&l), "bytes %zu, %zu", need, pn_hz_movie_yuv_bytes(&l));
        size_t n = R(8) ? need + (size_t)(R(3) ? 0 : R(200)) : need - 1 - (size_t)R((int)need);
        int W = (o.cw + 1) & ~1, H = (o.ch + 1) & ~1; size_t size = (size_t)W * H * 3 / 2;
        // the last row's last pair ends one byte past a buffer of just the bytes it needs
        int over = o.kind != NXYUV_I420 && o.cl / 2 * 2 + W > o.stride && n == need;
        uint8_t *src = malloc(n + (size_t)over + !n), *a = malloc(size), *b = malloc(size);
        for (size_t k = 0; k < n; k++) src[k] = (uint8_t)rnd();
        if (over) src[n] = 128;   // what the port has there, in a byte the old C may read
        memset(a, 0xee, size); memset(b, 0xee, size);
        int ra = nx_yuv_to_nv12(src, n, &o, a); bool rb = pn_hz_movie_yuv_to_nv12(src, n, &l, b, size);
        SAME(!ra == rb, "kind %d stride %d slice %d crop %d,%d %dx%d, %zu of %zu bytes: %d, %d", o.kind, o.stride, o.slice, o.cl, o.ct, o.cw, o.ch, n, need, ra, rb);
        SAME(!memcmp(a, b, size), "the picture: kind %d stride %d slice %d crop %d,%d %dx%d", o.kind, o.stride, o.slice, o.cl, o.ct, o.cw, o.ch);
        SAME(!pn_hz_movie_yuv_to_nv12(src, n, &l, b, size - 1), "no room");
        pictures += rb; refused += !rb; past += over && rb;
        free(src); free(a); free(b);
    }
    printf("%ld pictures (%ld with the byte the old C read past the buffer), %ld refused: %d differ\n", pictures, past, refused, failed);
    if (argc > 1) for (int kind = 1; kind <= 3; kind++) {
        nx_yuv_layout o = {kind, 1920, 1088, 0, 0, 1920, 1080}; PnHzYuvLayout l; memcpy(&l, &o, sizeof l);
        size_t n = 1920 * 1088 * 3 / 2, size = 1920 * 1080 * 3 / 2; uint8_t *src = malloc(n), *out = malloc(size); memset(src, 7, n); memset(out, 1, size);
        double t[2] = {1e9, 1e9};
        for (int round = 0; round < 200; round++) for (int k = 0; k < 2; k++) {
            double s = now(); if (k) pn_hz_movie_yuv_to_nv12(src, n, &l, out, size); else nx_yuv_to_nv12(src, n, &o, out);
            s = now() - s; if (s < t[k]) t[k] = s;
        }
        printf("1080p, layout %d: %.3f ms before, %.3f ms now\n", kind, t[0], t[1]); free(src); free(out);
    }
    return failed != 0 || !past || !refused;
}
