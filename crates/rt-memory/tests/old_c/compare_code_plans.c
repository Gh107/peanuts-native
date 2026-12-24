// SPDX-License-Identifier: GPL-3.0-only
// The loader's code plans in Rust (src/code_plan.rs, src/aspect_plan.rs) against the C they were (old_*.h): random specs, whole and damaged, for random images, and the same rows,
// answers and bytes from both. It also fails when an answer never came. Built and run by tests/test_code_plans_old_c.py; the first argument is the number of rounds, the second the seed.
#include <stdarg.h>
#include <stdio.h>
#include "old_option_patch.h"
#include "old_aspect_plan.h"
#include "pn_memory.h"
static uint64_t rs;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 11; }
#define R(n) (rnd() % (n))
#define MAIN 0x4000u
static _Alignas(0x1000) uint8_t mem[0x10000];
static uint8_t seed[sizeof mem], after[sizeof mem];
static char spec[1 << 17]; static size_t len;
static const char *ids[2] = {"00112233445566778899aabbccddeeff", "ffeeddccbbaa99887766554433221100"};
static uint64_t seen[3][6], skipped;   // per kind of plan: written, none, -1 .. -4
static int fail(const char *what) { printf("DIFF: %s\nspec: %.2000s\n", what, spec); return 1; }
static void add(const char *f, ...) { va_list a; va_start(a, f); len += (size_t)vsnprintf(spec + len, sizeof spec - len, f, a); va_end(a); }
static uint32_t swap(uint32_t w) { return w >> 24 | (w >> 8 & 0xff00) | (w << 8 & 0xff0000) | w << 24; }
static void put(uint64_t off, uint32_t w) { memcpy(seed + off, &w, 4); }
static uint32_t get(uint64_t off) { uint32_t w; memcpy(&w, seed + off, 4); return w; }
static uint32_t rnd32(void) { return (uint32_t)(rnd() ^ rnd() << 20); }
// one change to the text, of characters the format uses
static void damage(void) {
    static const char set[] = "0123456789abcdefxmrcdowpqbltu,;:-kXA";
    if (!len) return;
    size_t at = R(len);
    if (R(3) == 0) { memmove(spec + at, spec + at + 1, len - at); len--; }
    else if (R(2)) spec[at] = set[R(sizeof set - 1)];
    else if (len + 1 < sizeof spec) { memmove(spec + at + 1, spec + at, len - at + 1); spec[at] = set[R(sizeof set - 1)]; len++; }
}
static void note(int kind, int n) { seen[kind][n > 0 ? 0 : n == 0 ? 1 : 1 - n]++; }
// the old parser took a sign before an ADRP's register (strtoul), and read past an empty field: no row of a profile has either
static int left_out(void) {
    for (const char *p = spec; *p; p++)
        if (((*p == 'p' || *p == 'q') && p[1] == '-') || (*p == ',' && (p[1] == ',' || p[1] == ';' || !p[1]))) return 1;
    return 0;
}
static void plan_spec(int option) {
    int rows = R(40) ? (int)R(12) : 500 + (int)R(30);
    for (int i = 0; i < rows; i++) {
        if (i) add(R(30) ? ";" : ";;");
        add("%s,", ids[R(8) ? 0 : 1]);
        if (!R(option ? 60 : 12)) { add("clock,-,1"); continue; }
        char place = option && R(60) ? 'm' : "mmmrcdo"[R(7)]; int aux = place == 'c' || place == 'd';
        uint64_t off = (R(300) ? R(MAIN / 4) : MAIN / 4 - 1 + R(2)) * 4;
        add("%c0x%llx,", place, (unsigned long long)off);
        uint32_t word = rnd32();
        if (aux) add("-,"); else add("%08x,", swap(off < MAIN && R(400) ? (place != 'm' && !R(4)) ? (put(off, word), rnd32()) : get(off) : rnd32()));
        if (place == 'r' || place == 'o' || place == 'd' || (option ? R(60) : R(2))) { add("%08x", swap(word)); continue; }
        uint64_t arg = R(200) ? R(MAIN) & (R(100) ? ~3ull : ~0ull) : MAIN - 2 + R(4);
        if (R(3)) add("%c0x%llx", "bltu"[R(4)], (unsigned long long)arg); else add("%c%u:0x%llx", "pq"[R(2)], (unsigned)R(R(20) ? 32 : 40), (unsigned long long)arg);
    }
}
static void aspect_spec(void) {
    static const char *kinds[] = {"ratio_f32", "width_movz", "width_u32", "area_width_u32", "area_height_u32", "nop", "ratio_fmov", "ratio_movz", "ratio_movk"};
    int rows = R(40) ? (int)R(8) : 60 + (int)R(12);
    for (int i = 0; i < rows; i++) {
        int k = (int)R(9); uint32_t w = 0; uint32_t reg = (uint32_t)R(32), sf = (uint32_t)R(2) << 31;
        uint64_t off = R(500) ? (uint64_t)i * 0x40 + R(8) * 4 : MAIN - 4 + R(8); if (k != 0 && k != 2 && k != 3 && k != 4 && R(200)) off &= ~3ull; else if (!R(4)) off += R(4);
        if (k == 0) { float f = (float)(16.0 / 9.0 + (double)R(1000) / 1e5 - 0.005); memcpy(&w, &f, 4); }
        else if (k == 1) w = 0x52800000u | sf | (uint32_t)R(4) << 21 | (uint32_t)(R(8) ? 64 + R(4000) : R(65536)) << 5 | reg;
        else if (k <= 4) w = (uint32_t)(R(20) ? 64 + R(16321) : R(20000));
        else if (k == 5) w = 0x94000000u | (rnd32() & 0x3ffffff);
        else if (k == 6) w = R(2) ? 0x1e201800u | reg | (uint32_t)R(32) << 5 | (uint32_t)R(32) << 16 : 0xbd400000u | (rnd32() & 0x3fffff);
        else w = k == 7 ? 0x52800000u | sf | 0x8e39u << 5 | reg : 0x72a00000u | sf | 0x3fe3u << 5 | reg;
        if (!R(400)) w = rnd32();
        if (off + 4 <= MAIN && R(300)) put(off, w);
        if (i) add(";");
        add("%s,%s,m0x%llx,%08x", ids[R(8) ? 0 : 1], kinds[k], (unsigned long long)off, swap(w));
    }
}
static void aspect_text(char *s, size_t n) {
    static const char *fixed[] = {"21:9", "8:7", "4:3", "16:9", "32:9", "39:10", "", "21:9 ", " 21: 9", "+8:+7", "-21:-9", "21 :9", "x", "21", "21:", ":9", "0:0", "1920:1080"};
    if (R(3)) snprintf(s, n, "%u:%u", (unsigned)R(3000), (unsigned)R(3000)); else snprintf(s, n, "%s", fixed[R(sizeof fixed / sizeof *fixed)]);
}
int main(int argc, char **argv) {
    long rounds = argc > 1 ? atol(argv[1]) : 100000; rs = 88172645463325252ull + (argc > 2 ? strtoull(argv[2], 0, 10) * 1000003 : 0);
    static struct fpw_plan a; static struct PnMemPlan b; static struct asp_plan c;
    for (long round = 0; round < rounds; round++) {
        for (size_t i = 0; i < sizeof seed; i += 8) { uint64_t v = rnd() * 0x9e3779b97f4a7c15ull; memcpy(seed + i, &v, 8); }
        len = 0; spec[0] = 0;
        int kind = (int)R(3);
        if (kind == 2) aspect_spec(); else plan_spec(kind);
        if (!R(4)) for (int i = (int)R(3); i >= 0; i--) damage();
        if (left_out()) { skipped++; continue; }
        int x, y;
        if (kind == 0) {
            x = fpw_plan_parse(spec, ids[0], &a); y = pn_mem_plan_parse(spec, ids[0], &b);
            if (x != y) return fail("the rows of a plan");
            if (x < 0) { note(0, x); continue; }
            if ((unsigned)x != b.n || a.n != b.n || !!a.clock != b.clock || !!a.aux != b.aux) return fail("a plan's facts");
            for (unsigned i = 0; i < a.n; i++) {
                const struct fpw_insn *p = &a.row[i]; const struct PnMemPlanRow *q = &b.row[i];
                if (p->where != (char)q->place || p->op != (char)q->op || p->off != q->off || p->arg != q->arg || p->expected != q->expected || p->word != q->word || p->reg != q->reg) return fail("a row");
            }
            int owned = !R(4); uint64_t code = a.aux ? MAIN : 0, data = a.aux ? 2 * MAIN : 0;
            memcpy(mem, seed, sizeof mem); x = fpw_plan_apply(&a, mem, MAIN, code, data, owned); memcpy(after, mem, sizeof mem);
            memcpy(mem, seed, sizeof mem); y = pn_mem_plan_apply(&b, mem, MAIN, code, data, owned);
        } else if (kind == 1) {
            uint64_t end = R(10) ? MAIN : R(MAIN);
            memcpy(mem, seed, sizeof mem); x = dm_option_patch(spec, ids[0], mem, end); memcpy(after, mem, sizeof mem);
            memcpy(mem, seed, sizeof mem); y = pn_mem_option_patch(spec, ids[0], mem, end);
        } else {
            char s[32]; aspect_text(s, sizeof s);
            double shape = asp_shape(s), rust = pn_mem_aspect_shape(s);
            if (shape != rust) return fail(s);
            if (!shape) shape = 0.4 + (double)R(3600) / 1000;
            struct PnMemAspectSites at;
            memcpy(mem, seed, sizeof mem); x = asp_plan_parse(spec, ids[0], &c); x = x < 0 ? -4 : asp_plan_apply(&c, mem, MAIN, shape); memcpy(after, mem, sizeof mem);
            memcpy(mem, seed, sizeof mem); y = pn_mem_aspect_apply(spec, ids[0], mem, MAIN, shape, &at);
            for (int i = 0; i < x && x == y; i++) if (at.off[i] != c.row[i].off) return fail("a written site");
        }
        if (x != y) { printf("%d, %d\n", x, y); return fail("the answer"); }
        if (memcmp(mem, after, sizeof mem)) return fail("the bytes written");
        note(kind, x);
    }
    for (int k = 0; k < 3; k++) {
        printf("%s: written %llu, no rows %llu, -1 %llu, -2 %llu, -3 %llu, -4 %llu\n", k == 0 ? "frame rate" : k == 1 ? "options" : "aspect", (unsigned long long)seen[k][0], (unsigned long long)seen[k][1],
               (unsigned long long)seen[k][2], (unsigned long long)seen[k][3], (unsigned long long)seen[k][4], (unsigned long long)seen[k][5]);
        for (int i = 0; i < 6; i++) if (!seen[k][i] && !(k == 0 && i == 5) && !(k == 1 && i == 4)) { printf("an answer never came\n"); return 1; }
    }
    printf("PASS: old C and Rust agree on %llu specs (%llu left out)\n", (unsigned long long)rounds - (unsigned long long)skipped, (unsigned long long)skipped);
    return 0;
}
