// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/fps_lock.rs against the C it was ported from (old_fps_lock.h): every kind at every cap, each on random values, on those at the ends of what the kind has in play and on
// what was written before. Built and run by tests/test_fps_lock_old_c.py.
#include <math.h>
#include <stdio.h>
#include "old_fps_lock.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
#define R(n) ((unsigned)((rnd() >> 7) % (n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)
enum { KINDS = PnFpsKind_IntervalModeU32 + 1, MANY = 2000000 };

static uint64_t f32_bits(float f) { uint32_t b; memcpy(&b, &f, sizeof b); return b; }
static uint64_t now_of(int kind, uint32_t scale) {
    static const float ends[] = {0, 8, 10, 100, 120, 0.1f, 1.0f / 120, 6000, -30, INFINITY, NAN};
    if (!R(8)) return kind == FPS_F64 ? rnd() : kind == EXTRA_VSYNCS_U8 ? (uint16_t)rnd() : (uint32_t)rnd();
    switch (kind) {
    case FPS_F64: { double d = R(3) ? (double)R(1300) / 10 : (double)ends[R(11)]; if (!R(4)) d = nextafter(d, R(2) ? 1e9 : -1e9); uint64_t b; memcpy(&b, &d, sizeof b); return b; }
    case FPS_F32: case MS_F32: case SECS_F32: {
        float f = R(3) ? kind == SECS_F32 ? (float)R(1200) / 10000 : (float)R(1300) / 10 : ends[R(11)];
        return f32_bits(R(4) ? f : nextafterf(f, R(2) ? 1e9f : -1e9f));
    }
    case TICKS_U32: { uint32_t at = R(2) ? scale / 120 : scale / 10; return R(2) ? at + R(3) - 1 : scale / (1 + R(130)); }
    case EXTRA_VSYNCS_U8: return R(4) << 8 | R(4);
    case FPS_I32: return R(130);
    default: return R(7);
    }
}

int main(void) {
    static long wrote[KINDS], left[KINDS];
    for (int fps = -100; fps < 200; fps++) SAME(!!target_ok(fps) == pn_hz_fps_cap_ok(fps), "the cap %d", fps);
    for (int i = 0; i < 6; i++) SAME(k_rates[i] == pn_hz_fps_cap_at((uint32_t)i), "the cap of bit %d", i);
    SAME(!pn_hz_fps_cap_at(6) && !pn_hz_fps_cap_at(UINT32_MAX), "a cap past the last");
    for (int kind = 0; kind < KINDS; kind++) {
        SAME(!!follows_game(kind) == pn_hz_fps_lock_follows_game((PnFpsKind)kind), "kind %d follows the game", kind);
        for (int fps = 1; fps <= 240; fps++) for (int most = 0; most <= 60; most++)
            SAME(!!row_holds(kind, fps, most) == pn_hz_fps_lock_holds((PnFpsKind)kind, fps, most), "kind %d holds %d of at most %d", kind, fps, most);
        for (int i = 0; i < MANY; i++) {
            static const uint32_t scales[] = {19200000, 1000000000, 0, 7, UINT32_MAX};
            int fps = k_rates[R(6)]; uint32_t scale = scales[R(8) ? R(2) : R(5)];
            uint64_t now = now_of(kind, scale), a = 7, b = 7;
            for (int again = 0; again < 2; again++) {
                int x = old_value(kind, scale, fps, now, &a), y = pn_hz_fps_lock_value((PnFpsKind)kind, scale, fps, now, &b);
                SAME(x == y && a == b, "kind %d, %d fps, %#llx: %d %#llx, now %d %#llx", kind, fps, (unsigned long long)now, x, (unsigned long long)a, y, (unsigned long long)b);
                if (!x) { left[kind]++; break; }
                wrote[kind]++; now = a;
            }
        }
        if (!left[kind] || (!wrote[kind] && kind != STEPS_I32)) { printf("kind %d: %ld written, %ld left\n", kind, wrote[kind], left[kind]); failed++; }
    }
    printf("engine frame rate limits: %s\n", failed ? "FAILED" : "as the old C");
    return failed != 0;
}
