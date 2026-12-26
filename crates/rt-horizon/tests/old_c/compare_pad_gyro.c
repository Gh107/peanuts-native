// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/pad_gyro.rs against the C it was ported from (old_pad_motion.h): runs of samples from a controller at rest, turned, shaken, thrown, with gaps and with
// numbers that are none, and the same bits from both after every one. Built with -ffp-contract=off (tests/test_pad_gyro_old_c.py): Rust never fuses a multiply and an add, and C
// may. It also fails when a case was never reached.
#include "old_pad_motion.h"
#include "pn_horizon.h"
#include <stdio.h>
#include <string.h>

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static float frnd(float by) { return ((float)(rnd() % 2000001) / 1000000.f - 1) * by; }
static int failed;
static long samples, first, later, still, gaps, back, odd;
static int same(const void *a, const void *b, int n, size_t of) {   // the same bits; any NaN is like any other
    for (int i = 0; i < n; i++) {
        const char *x = (const char *)a + (size_t)i * of, *y = (const char *)b + (size_t)i * of;
        if (!memcmp(x, y, of)) continue;
        double p, q; if (of == 4) { float f, g; memcpy(&f, x, 4); memcpy(&g, y, 4); p = f; q = g; } else { memcpy(&p, x, 8); memcpy(&q, y, 8); }
        if (p == p || q == q) return 0;
    }
    return 1;
}

int main(void) {
    static const float edge[] = {0, -0.f, 0.06f, 0.05999f, 0.06001f, 1e30f, NAN, INFINITY, -INFINITY, 1e-40f};
    for (int run = 0; run < 4000; run++) {
        pad_motion_cal a; pad_motion_cal_reset(&a);
        PnPadGyro b = {0};
        uint64_t t = rnd() % 5 ? rnd() % 1000000000000ull : 0;
        float off[3], up[3] = {0, 0, 9.80665f}, turn[3] = {0}, noise = 0.001f; for (int i = 0; i < 3; i++) off[i] = frnd(0.03f);
        for (int s = 0; s < 1000; s++) {
            if (rnd() % 200 == 0) switch (rnd() % 4) {
            case 0: for (int i = 0; i < 3; i++) turn[i] = frnd(4); break;
            case 1: memset(turn, 0, sizeof turn); noise = 0.001f; break;
            case 2: noise = frnd(0.1f); break;
            default: up[0] = frnd(9.8f); up[2] = sqrtf(9.80665f * 9.80665f - up[0] * up[0]); if (rnd() % 4 == 0) up[1] = frnd(20); else up[1] = 0; break;
            }
            uint64_t step = 5000000 - 200000 + rnd() % 400000;
            if (rnd() % 300 == 0) { step = 100000000 - 1 + rnd() % 3; gaps++; }
            if (rnd() % 3000 == 0) { step = 0 - rnd() % 9000000; back++; }   // a clock that went back
            t += step;
            float acc[3], gyro[3], ga[3], gb[3], wa[3], wb[3];
            for (int i = 0; i < 3; i++) { acc[i] = up[i] + frnd(0.05f); gyro[i] = off[i] + turn[i] + frnd(noise); }
            if (rnd() % 400 == 0) { gyro[rnd() % 3] = edge[rnd() % (sizeof edge / sizeof *edge)]; odd++; }
            if (rnd() % 400 == 0) { acc[rnd() % 3] = edge[rnd() % (sizeof edge / sizeof *edge)]; odd++; }
            int had = a.have_bias; float was = a.bias[0]; int n = a.n;
            pad_motion_feed(&a, acc, gyro, t, ga, wa);
            pn_hz_pad_gyro_sample(&b, acc, gyro, t, gb, wb);
            if (!(same(ga, gb, 3, 4) && same(wa, wb, 3, 4) && same(a.bias, b.offset, 3, 4) && same(a.sum, b.sum, 3, 8) && (uint32_t)a.n == b.samples && !!a.have_bias == b.found
                  && a.last == b.last && (!a.n || a.t0 == b.since)) && failed++ < 10)
                printf("DIFF run %d sample %d: rate %g, %g; offset %g, %g; %d, %u samples\n", run, s, wa[0], wb[0], a.bias[0], b.offset[0], a.n, b.samples);
            samples++; still += a.n > 0; first += !had && a.have_bias; later += had && n && !a.n && a.bias[0] != was;
        }
    }
    printf("%ld samples (%ld still; %ld first offsets, %ld later ones; %ld gaps, %ld clocks back, %ld odd numbers): %d differ\n", samples, still, first, later, gaps, back, odd, failed);
    return failed != 0 || !still || !first || !later || !gaps || !back || !odd;
}
