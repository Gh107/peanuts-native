// SPDX-License-Identifier: GPL-3.0-only
// What the memory rows write: crates/rt-horizon/src/fps_memory.rs against the C it was ported from (old_fps_memory.h), on random rows over the same memory.
#include <stdio.h>
#include <stdlib.h>
#include "pn_horizon.h"
#include "old_fps_memory.h"

static uint32_t seed = 1;
static uint32_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 17; return seed ^= seed << 5; }
#define R(n) (rnd() % (n))
#define PICK(a) (a)[R(sizeof (a) / sizeof *(a))]
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 8) { printf(__VA_ARGS__); puts(""); } } while (0)

enum { SIZE = 512, BASE = 0x10000, MANY = 1000000 };   // the guest's memory: SIZE bytes at BASE, all else unreadable
static uint8_t mem[SIZE];
static int in(uint64_t a, size_t n) { return a >= BASE && n <= SIZE && a - BASE <= SIZE - n; }
static int rd(uint64_t a, void *out, size_t n) { if (!in(a, n)) return 0; memcpy(out, mem + (a - BASE), n); return 1; }
static void put(uint64_t a, const void *v, size_t n) { SAME(in(a, n) && !(a % n), "a store of %zu at %#llx", n, (unsigned long long)a); if (in(a, n)) memcpy(mem + (a - BASE), v, n); }
static void w8(uint64_t a, uint8_t v) { put(a, &v, 1); }
static void w16(uint64_t a, uint16_t v) { put(a, &v, 2); }
static void w32(uint64_t a, uint32_t v) { put(a, &v, 4); }
static const PnFpwMemory guest = {rd, w8, w16, w32};

static uint64_t offset(void) {
    if (!R(40)) return UINT64_MAX - R(16);
    return R(30) ? R(SIZE / 4) * 4 : R(SIZE + 8);
}
static PnFpwRow row(PnFpwKind kind) {
    static const float factors[] = {1, 30, 60, 2, 100, .0625f, .066666667f, 1.95f, .14f, 5};
    PnFpwRow r; memset(&r, 0, sizeof r);
    r.kind = kind; r.offset = offset(); r.copies = 1 + R(2); r.aux = R(4) == 0; r.direct = r.aux || R(2);
    if (!r.direct) { r.offset &= ~7ull; r.nchain = R(5); }
    for (unsigned k = 0; k < r.nchain; k++) r.chain[k] = R(40) ? R(16) * 8 : offset();
    r.a = PICK(factors); r.b = PICK(factors);
    if (kind == PnFpwKind_FlagCapU8 || kind == PnFpwKind_FlagCapU32Gt) { r.a = (float)R(3); r.b = 30; }
    r.ticks = R(2) ? 1000000000 : 141120000; r.ticks_max = R(2) ? 1 : r.ticks / (1 + R(15));
    return r;
}
int main(void) {
    static const double times[] = {0, 1. / 240, 1. / 120, 1. / 60, .0173, 1. / 30, .05, .1, 1, -1, NAN, INFINITY, -INFINITY};
    static long wrote[PnFpwKind_ZeroU8 + 1], capped, reached;
    for (int i = 0; i < MANY; i++) {
        PnFpwRows rows; memset(&rows, 0, sizeof rows);
        rows.n = R(5);
        // the old C cleared the bytes before it wrote any other row, and the time step pairs are not compared
        for (unsigned k = 0; k < rows.n; k++) {
            PnFpwKind kind = 1 + R(PnFpwKind_ZeroU8);
            if (kind == PnFpwKind_TimeStepPair) kind = PnFpwKind_StepTicksU32;
            if (kind == PnFpwKind_ZeroU8 && k && rows.row[k - 1].kind != PnFpwKind_ZeroU8) kind = PnFpwKind_ZeroU16;
            rows.row[k] = row(kind);
        }
        for (unsigned k = 0; k < SIZE; k += 8) {
            uint64_t p = R(3) ? BASE + R(SIZE / 8) * 8 : R(3) ? BASE + R(SIZE + 4) : R(2) ? 0 : ((uint64_t)rnd() << 32 | rnd());
            memcpy(mem + k, &p, 8);
        }
        uint8_t before[SIZE], old[SIZE]; memcpy(before, mem, SIZE);
        uint64_t aux = R(4) ? BASE + R(SIZE / 8) * 8 : 0, base = R(50) ? BASE : 0;
        int fps = R(4) ? (int[]){15, 20, 30, 40, 45, 60, 90, 120}[R(8)] : (int)R(140) - 5;
        double elapsed = R(3) ? PICK(times) : R(100000) * 1e-6;
        SAME(!!fpw_rate_ok(&rows, fps) == pn_hz_fpw_rate_ok(&rows, fps), "the rate %d", fps);
        int cap = fpw_effective_cap(&rows, base, aux, fps, rd);
        SAME(cap == pn_hz_fpw_effective_cap(&rows, base, aux, fps, rd), "the cap of %d", fps);
        capped += cap != fps;
        int split = 0;   // two bytes of which only the first can be read: the old C cleared that one, now the row waits as every other kind's does
        for (unsigned k = 0; k < rows.n; k++) {
            uint64_t a = fpw_address(&rows.row[k], base, aux, rd);
            SAME(a == pn_hz_fpw_address(&rows.row[k], base, aux, rd), "the address of row %u", k);
            reached += a != 0;
            split |= rows.row[k].kind == PnFpwKind_ZeroU8 && rows.row[k].copies == 2 && in(a, 1) != in(a + 1, 1);
        }
        if (split) continue;
        unsigned n = fpw_apply_bytes(&rows, base, aux, fps, rd, w8);
        n += fpw_apply_context_storage(&rows, base, aux, fps, elapsed, rd, w32, w16);
        memcpy(old, mem, SIZE); memcpy(mem, before, SIZE);
        unsigned m = pn_hz_fpw_apply(&rows, base, aux, fps, elapsed, &guest);
        SAME(n == m && !memcmp(old, mem, SIZE), "case %d: %u and %u writes, %u rows, the first of kind %u, at %d fps after %g s", i, n, m, rows.n, rows.row[0].kind, fps, elapsed);
        if (rows.n == 1) wrote[rows.row[0].kind] += n;
    }
    for (int k = 1; k <= PnFpwKind_ZeroU8; k++)
        SAME(k == PnFpwKind_TimeStepPair || k == PnFpwKind_FlagCapU8 || k == PnFpwKind_FlagCapU32Gt || wrote[k] > MANY / 2000, "kind %d wrote %ld times", k, wrote[k]);
    SAME(capped > MANY / 100 && reached > MANY, "%ld capped, %ld reached", capped, reached);
    if (failed) { printf("%d differences\n", failed); return 1; }
    puts("fps_memory: as the old C");
    return 0;
}
