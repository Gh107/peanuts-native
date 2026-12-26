// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/font_file.rs against the C it was ported from (old_font_file.h): made-up font files, whole, cut short and damaged, and the files named as arguments. Built and
// run by tests/test_font_file_old_c.py.
#include <stdio.h>
#include <stdlib.h>
#include "pn_horizon.h"
#include "old_font_file.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed; static long usable, variable_ones, whys; static const char *seen[16];

// f: 8 bytes for the header, then n of the file
static void check(uint8_t *f, size_t n, const char *name) {
    uint8_t old[8], now[8]; font_t o = {f, n + 8};
    old_header(old, n); pn_hz_font_header(now, n);
    const char *a = font_unusable(&o), *b = pn_hz_font_unusable(f + 8, n);
    int va = font_variable(&o), vb = pn_hz_font_variable(f + 8, n);
    if ((!a != !b || (a && strcmp(a, b)) || va != vb || memcmp(old, now, 8)) && failed++ < 10) printf("DIFF %s (%zu bytes): \"%s\" \"%s\", variable %d %d\n", name, n, a ? a : "", b ? b : "", va, vb);
    usable += !a; variable_ones += va;
    if (a) { int i = 0; while (i < whys && strcmp(seen[i], a)) i++; if (i == whys && whys < 16) seen[whys++] = a; }
}
static void put32(uint8_t *p, uint32_t v) { p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16); p[2] = (uint8_t)(v >> 8); p[3] = (uint8_t)v; }

int main(int argc, char **argv) {
    static const char *const tag[] = {"head", "cmap", "glyf", "loca", "maxp", "fvar", "gvar", "CFF ", "name", "heae"};
    static const char *const version[] = {"\0\1\0\0", "true", "ttcf", "OTTO", "\0\2\0\0", "wOF2"};
    for (long i = 0; i < 6000000; i++) {
        uint8_t made[8 + 12 + 16 * 12 + 64]; unsigned k = R(3) ? 5 + R(6) : R(12); size_t dir = 12 + 16 * (size_t)k, n = dir + R(65);
        for (size_t b = 0; b < sizeof made; b += 8) { uint64_t v = rnd(); memcpy(made + b, &v, sizeof made - b < 8 ? sizeof made - b : 8); }
        uint8_t *t = made + 8; memcpy(t, version[R(3) ? R(2) : R(6)], 4); t[4] = R(200) ? 0 : 1; t[5] = (uint8_t)(R(20) ? k : R(256));
        unsigned first = R(2) ? 0 : R(10);
        for (unsigned j = 0; j < k; j++) {
            uint8_t *r = t + 12 + 16 * j; memcpy(r, tag[R(12) ? (first + j) % 10 : R(10)], 4);
            uint32_t off = R((unsigned)n + 1), len = R(60) ? R((unsigned)(n - off) + 1) : R(3) ? (uint32_t)(n - off) + R(3) : (uint32_t)rnd();
            put32(r + 8, R(200) ? off : (uint32_t)rnd()); put32(r + 12, len);
        }
        if (!R(8)) n = R((unsigned)n + 1);
        uint8_t *exact = malloc(8 + n); if (!exact) return 2;   // its own block, so a read past the file is seen by a sanitizer
        memcpy(exact, made, 8 + n); check(exact, n, "made-up"); free(exact);
    }
    for (int i = 1; i < argc; i++) {
        FILE *f = fopen(argv[i], "rb"); if (!f) { printf("cannot open %s\n", argv[i]); failed++; continue; }
        fseek(f, 0, SEEK_END); long n = ftell(f); rewind(f); uint8_t *b = calloc(1, 8 + (size_t)n);
        if (!b || fread(b + 8, 1, (size_t)n, f) != (size_t)n) { printf("cannot read %s\n", argv[i]); failed++; } else check(b, (size_t)n, argv[i]);
        free(b); fclose(f);
    }
    if (!usable || !variable_ones || whys != 7) { printf("a case was never reached: %ld usable, %ld variable, %ld reasons\n", usable, variable_ones, whys); failed++; }
    printf("font files: %ld usable, %ld variable, %ld reasons, %d named files: %s\n", usable, variable_ones, whys, argc - 1, failed ? "FAILED" : "as the old C");
    return failed != 0;
}
