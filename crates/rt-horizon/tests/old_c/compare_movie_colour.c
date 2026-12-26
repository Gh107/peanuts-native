// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/movie_colour.rs against the C it was ported from (old_movie_vui.h): H.264 SPSs of random fields, every profile and order count type, whole, cut at
// every byte and with bits turned over, with and without their emulation prevention bytes, and plain noise. Each input lies at the end of a heap block of its own size, so that
// a build with -fsanitize=address sees a read past it on either side. Built and run by tests/test_movie_colour_old_c.py.
#include "old_movie_vui.h"
#include "pn_horizon.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
static int failed;
static long calls, reads, spaces[3], ranges[2];

static uint8_t raw[8192];
static int nbits;
static void put(uint32_t v, int n) {
    for (int i = n - 1; i >= 0; i--, nbits++) {
        if (!(nbits & 7)) raw[nbits >> 3] = 0;
        raw[nbits >> 3] |= (uint8_t)((v >> i & 1) << (7 - (nbits & 7)));
    }
}
static void ue(uint32_t v) { int z = 0; while ((v + 1) >> (z + 1)) z++; put(0, z); put(v + 1, z + 1); }
static uint32_t few(void) { return rnd() % 4 ? (uint32_t)(rnd() % 6) : (uint32_t)(rnd() % 70000); }
static int coin(int of) { return rnd() % (unsigned)of == 0; }

static void one(const uint8_t *src, int n) {
    uint8_t *p = malloc((size_t)n + !n);
    if (n) memcpy(p, src, (size_t)n);
    int a = -1, b = -1; int32_t c = -1, d = -1;
    int was = h264_sps_colour(p, (size_t)n, &a, &b);
    bool is = pn_hz_movie_h264_colour(p, (size_t)n, &c, &d);
    if ((was != is || a != c || b != d) && failed++ < 10) printf("DIFF %d bytes: %d (%d, %d), %d (%d, %d)\n", n, was, a, b, is, c, d);
    calls++; reads += was;
    if (was) { spaces[a]++; ranges[b]++; }
    free(p);
}

static void sps(void) {   // random fields in an SPS's order
    static const uint8_t profiles[] = {66, 77, 88, 100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135};
    static const uint8_t codes[] = {1, 1, 1, 13, 9, 2, 6, 14};
    int profile = coin(20) ? (int)(rnd() & 255) : profiles[rnd() % sizeof profiles];
    nbits = 0;
    put((uint32_t)profile, 8); put((uint32_t)rnd() & 0xffff, 16); ue(few());
    int high = 0; for (size_t i = 3; i < sizeof profiles; i++) high |= profile == profiles[i];
    if (high) {
        uint32_t chroma = (uint32_t)(rnd() % 4); ue(chroma); if (chroma == 3) put(coin(2), 1);
        ue(few()); ue(few()); put(coin(2), 1);
        int lists = coin(2); put((uint32_t)lists, 1);
        if (lists) for (int i = 0; i < (chroma != 3 ? 8 : 12); i++) {
            int has = coin(2); put((uint32_t)has, 1);
            // the reader stops at a next scale of 0; what it leaves becomes the next field, as in a damaged stream
            if (has) for (int j = 0, end = coin(3) ? (int)(rnd() % 16) : i < 6 ? 16 : 64; j < end; j++) ue(few() % 512);
        }
    }
    ue(few()); uint32_t poc = (uint32_t)(rnd() % 3); ue(poc);
    if (!poc) ue(few());
    if (poc == 1) { put(coin(2), 1); ue(few()); ue(few()); uint32_t k = (uint32_t)(rnd() % 9); ue(k); while (k--) ue(few()); }
    ue(few()); put(coin(2), 1); ue(few()); ue(few());
    int frames = coin(2); put((uint32_t)frames, 1); if (!frames) put(coin(2), 1);
    put(coin(2), 1);
    int crop = coin(2); put((uint32_t)crop, 1); if (crop) for (int i = 0; i < 4; i++) ue(few());
    int vui = !coin(5); put((uint32_t)vui, 1);
    if (vui) {
        int ratio = coin(2); put((uint32_t)ratio, 1);
        if (ratio) { int own = coin(2); put(own ? 255 : (uint32_t)(rnd() % 17), 8); if (own) put(coin(2) ? 0 : (uint32_t)rnd(), 32); }
        int over = coin(2); put((uint32_t)over, 1); if (over) put(coin(2), 1);
        int signal = !coin(5); put((uint32_t)signal, 1);
        if (signal) {
            put(5, 3); put(coin(2), 1); int colours = !coin(5); put((uint32_t)colours, 1);
            if (colours) for (int i = 0; i < 3; i++) put(codes[rnd() % sizeof codes], 8);
        }
        put((uint32_t)rnd(), 8);
    }
    put(1, 1);
}
static int nal(uint8_t *out, int prevent) {
    int n = (nbits + 7) >> 3, o = 0, zeros = 0;
    out[o++] = 0x67;
    for (int i = 0; i < n; i++) {
        if (prevent && zeros >= 2 && raw[i] <= 3) { out[o++] = 3; zeros = 0; }
        out[o++] = raw[i]; zeros = raw[i] ? 0 : zeros + 1;
    }
    return o;
}

int main(void) {
    static uint8_t b[2 * sizeof raw];
    for (int i = 0; i < 30000; i++) {
        sps();
        int n = nal(b, !coin(8));
        one(b, n);
        if (i % 10 == 0) for (int cut = 0; cut < n; cut++) one(b, cut);
        for (int k = 0; k < 6; k++) { int bit = 8 + (int)(rnd() % (unsigned)(n * 8 - 8)); b[bit >> 3] ^= (uint8_t)(1 << (bit & 7)); one(b, n); }
    }
    for (int i = 0; i < 200000; i++) {   // noise, half of it mostly zeros and threes
        int n = (int)(rnd() % 80);
        for (int k = 0; k < n; k++) b[k] = (uint8_t)(i & 1 ? rnd() : coin(4) ? rnd() : coin(3) ? 3 : 0);
        one(b, n);
    }
    printf("%ld SPSs, %ld read (%ld BT.601, %ld BT.709, %ld BT.2020; %ld full range): %d differ\n", calls, reads, spaces[0], spaces[1], spaces[2], ranges[1], failed);
    return failed != 0 || !spaces[1] || !spaces[2] || !ranges[1];
}
