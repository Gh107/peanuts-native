// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/decoder_search.rs against the C it was ported from (old_decoder_search.h): made-up mains with functions, strings and the code that takes their addresses, near misses
// among them, and the same answer or the same refusal from both. Built and run by tests/test_decoder_search_old_c.py.
#define _GNU_SOURCE
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pn_horizon.h"

typedef struct { uint8_t *base; uint64_t text_end, ro_off, data_off; } module_t;
static jmp_buf refused; static char g_why[512];
#define die(...) do { snprintf(g_why, sizeof g_why, __VA_ARGS__); longjmp(refused, 1); } while (0)
#ifdef _WIN32
static void *memmem(const void *h, size_t n, const void *w, size_t l) { const uint8_t *p = h; for (size_t i = 0; i + l <= n; i++) if (!memcmp(p + i, w, l)) return (void *)(p + i); return NULL; }
#endif
#include "old_decoder_search.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
enum { TEXT = 0x6000, RO = 0x7000, END = 0x9000, MAXF = 40 };
static uint8_t image[END + 64];
static void put32(size_t at, uint32_t v) { memcpy(image + at, &v, 4); }

static unsigned put_string(unsigned at, const char *before, const char *s, const char *after) {   // into the read-only data; where it starts
    snprintf((char *)image + RO + at, 256, "%s%s%s", before, s, after);
    return RO + at;
}
static void refer(uint32_t at, uint32_t to) {   // code at `at` that takes the address `to`, or nearly
    unsigned x = R(31), gap = R(6) ? 1 + R(7) : 8 + R(3); uint32_t pages = (to >> 12) - (at >> 12);
    if (at + 4 * gap + 4 > TEXT) return;
    put32(at, 0x90000000u | (pages & 3) << 29 | (pages >> 2 & 0x7ffff) << 5 | x);
    if (gap > 2 && !R(4)) put32(at + 4, 0x91000000u | R(0x1000) << 10 | ((x + 1) & 31) << 5);   // an add of another register between them
    put32(at + 4 * gap, 0x91000000u | (to & 0xfff) << 10 | (R(20) ? x : (x + 1) & 31) << 5 | R(31));
}
static void put_table(const uint32_t *start, unsigned n) {   // MOD0 and .eh_frame_hdr, in one of the encodings
    static const uint8_t encodings[] = {0x3b, 0x3b, 0x3b, 0x1b, 0x03, 0x33, 0x04, 0x34};
    unsigned enc = encodings[R(8)], mod0 = 0x40 + 4 * R(8), hdr = RO + 0x1000; uint32_t at = hdr + 12;
    if (!R(60)) enc = 0x3c;
    put32(4, mod0); memcpy(image + mod0, R(80) ? "MOD0" : "MOD1", 4); put32(mod0 + 16, hdr - mod0);
    image[hdr] = 1; image[hdr + 1] = 0x1b; image[hdr + 2] = 0x03; image[hdr + 3] = (uint8_t)enc; put32(hdr + 4, 0x1234); put32(hdr + 8, n);
    for (unsigned i = 0; i < 2 * n; i++) {
        uint64_t v = i % 2 ? hdr + i : start[i / 2];
        v -= (enc & 0x70) == 0x10 ? at : (enc & 0x70) == 0x30 ? hdr : 0;
        if ((enc & 0xf) == 4) { memcpy(image + at, &v, 8); at += 8; } else { put32(at, (uint32_t)v); at += 4; }
    }
}

int main(void) {
    long by_name = 0, streaming = 0, no_mod0 = 0, encoding = 0, many = 0, between = 0, none = 0;
    for (long round = 0; round < 200000; round++) {
        memset(image, 0, sizeof image);
        unsigned n = 6 + R(MAXF - 6); uint32_t start[MAXF], at = 0x100;
        for (unsigned i = 0; i < n; i++) { start[i] = at; at += 0x40 + 4 * R(60); }
        for (int i = 0; i < 40; i++) put32(4 * (0x40 + R((TEXT - 0x100) / 4)), (uint32_t)rnd());
        put_table(start, n);
        // the strings: the name, or strings that only hold it; the path; the message
        int named = !R(3);
        unsigned name = named ? put_string(4, R(8) ? "" : "x", "OodleLZ_Decompress", R(8) ? "" : ": x") : 0;
        unsigned path = put_string(0x200, R(2) ? "" : "../../oodle/", "oodlelzcompressors.cpp", R(4) ? "" : ":12");
        unsigned legacy = put_string(0x400, "", "OODLE ERROR : OodleLZ_Decompress: asked to decode Legacy compressor", R(2) ? "" : "!\n");
        if (!R(4)) refer(start[R(n)] + 4 * R(8), put_string(0x600, "", "oodlelzcompressors.cpp", ""));
        if (named) for (unsigned i = 0, users = R(5) ? 1 : 1 + R(7); i < users; i++) refer(start[R(n)] + 4 * R(8), name);
        if (named && !R(4)) refer(4 * R(16) + 0x80, name);   // before the first function
        unsigned first = R(n - 4);
        refer(start[first] + 4 * R(4), path); if (R(10)) refer(start[first] + 0x20, legacy);
        if (R(12)) refer(start[first + (R(8) ? 3 : 1 + R(4))] + 4 * R(8), path);
        if (!R(12)) refer(start[R(n)] + 4 * R(8), R(2) ? path : legacy);

        module_t m = {image, TEXT, RO, END}; PnMainImage i = {image, TEXT, RO, END};
        PnOodle rust = {0}; char why[256] = "";
        bool found = pn_hz_oodle_find(&i, &rust, why, sizeof why);
        uint64_t volatile off = 0; int volatile old = 0; g_why[0] = 0;
        if (!setjmp(refused)) { off = oodle_find(&m); if (!off) { lzd_find(&m); } old = 1; }
        bool same = found == (old != 0);
        if (same && !found) same = !strcmp(g_why + strlen("DM_OODLE_JOB: "), why);
        if (same && found) same = off ? rust.decompress == off : !rust.decompress && (uint8_t *)g_lzd.size == image + rust.memory_size_needed && (uint8_t *)g_lzd.create == image + rust.create
                                  && (uint8_t *)g_lzd.destroy == image + rust.destroy && (uint8_t *)g_lzd.some == image + rust.decode_some;
        if (!same) { printf("main %ld: C %d %#llx %s\nRust %d %#llx %s\n", round, old, (unsigned long long)off, g_why, found, (unsigned long long)rust.decompress, why); return 1; }
        by_name += found && rust.decompress; streaming += found && !rust.decompress;
        no_mod0 += !!strstr(why, "MOD0"); encoding += !!strstr(why, "encoding"); many += !!strstr(why, "expected exactly 1"); between += !!strstr(why, "between them"); none += !!strstr(why, "to find");
    }
    for (int a = 0; a < 256; a++) for (int b = 0; b < 256; b++) for (int n = 0; n < 4; n++) {
        uint8_t c[4] = {(uint8_t)a, (uint8_t)b}; int r = pn_hz_oodle_compressor(c, n);
        if (r != lzd_compressor(c, n) || (r >= 0) != old_fuzz(c, n)) { printf("compressor of %02x %02x, %d bytes: %d\n", a, b, n, r); return 1; }
    }
    printf("200000 mains: %ld by name, %ld streaming, refused: %ld no MOD0, %ld encoding, %ld too many, %ld not two between, %ld none: as the old C\n", by_name, streaming, no_mod0, encoding, many,
           between, none);
    if (!by_name || !streaming || !no_mod0 || !encoding || !many || !between || !none) { printf("an answer never came\n"); return 1; }
    return 0;
}
