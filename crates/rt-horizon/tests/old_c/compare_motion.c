// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/motion.rs against the C it was ported from (old_motion.h): the same frame maps, tunings and runs of samples to both, and the same bits from each.
// Built with -ffp-contract=off (tests/test_motion_old_c.py): Rust never fuses a multiply and an add, and C may. It also fails when a case was never reached.
#include <stdint.h>
#include <stdio.h>
#include "old_motion.h"
#include "pn_horizon.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static float frnd(float by) { return ((float)(rnd() % 2000001) / 1000000.f - 1) * by; }
static long nf;
static int same(const float *a, const float *b, int n) {   // the same bits; any NaN is like any other
    for (int i = 0; i < n; i++) if (memcmp(a + i, b + i, 4) && !(a[i] != a[i] && b[i] != b[i])) return 0;
    return 1;
}
#define CHECK(c, ...) do { if (!(c) && nf++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
enum { ST_MAP, ST_MIRROR, ST_REFUSED, ST_DEAD, ST_TUNED, ST_PRIMED, ST_UPRIGHT, ST_NO_GRAVITY, ST_GAP, ST_PULLED, ST_UNTRUSTED, ST_STILL, ST_ODD, ST_N };
static const char *const st_name[ST_N] = {"a map", "a mirror", "a refused map", "in the dead zone", "a tuned rate", "a level start", "an upright start", "a start without gravity",
    "a gap", "tilt pulled", "acceleration not trusted", "no turn", "not a number"};
static long seen[ST_N];

static void map_same(const char *s) {
    motion_map a; PnMotionMap b; memset(&a, 0x55, sizeof a); memset(&b, 0xaa, sizeof b);
    int ok = motion_map_parse(&a, s), got = pn_hz_motion_map(s, &b);
    CHECK(ok == got && !memcmp(a.src, b.src, sizeof a.src) && same(a.sign, b.sign, 3) && a.acc_sign == b.acc_sign && a.det == b.det, "map '%s': C %d, Rust %d", s ? s : "(null)", ok, got);
    seen[ok ? a.det < 0 ? ST_MIRROR : ST_MAP : ST_REFUSED]++;
}
static void maps(void) {
    static const char set[] = "xyzXYZ-+, ,,w";
    map_same(NULL); map_same("");
    for (int r = 0; r < 2000000; r++) {
        char s[24]; int n = 0;
        if (r & 1) { int len = (int)(rnd() % 9); while (n < len) s[n++] = set[rnd() % (sizeof set - 1)]; }
        else for (int i = 0; i < 3; i++) {   // nearly right: axes with signs and spaces around them, now and then one character changed
            if (i) s[n++] = ',';
            if (rnd() % 4 == 0) s[n++] = ' ';
            if (rnd() % 2) s[n++] = rnd() % 4 ? '-' : '+';
            s[n++] = "xyzXYZ"[rnd() % 6];
            if (rnd() % 4 == 0) s[n++] = ' ';
        }
        if (n && rnd() % 8 == 0) s[rnd() % (uint64_t)n] = set[rnd() % (sizeof set - 1)];
        s[n] = 0; map_same(s);
    }
}
static void shapes(void) {
    for (int r = 0; r < 2000000; r++) {
        float by = rnd() & 1 ? 0.02f : 10, a[3] = {frnd(by), frnd(by), frnd(by)}, b[3], sens = 0.1f + (float)(rnd() % 1000) / 500, dz = rnd() % 4 ? 0.5f * (float)M_PI / 180 : 0;
        memcpy(b, a, sizeof a); motion_shape(a, sens, dz); pn_hz_motion_shape(b, sens, dz);
        CHECK(same(a, b, 3), "shape: C %a %a %a, Rust %a %a %a", a[0], a[1], a[2], b[0], b[1], b[2]);
        seen[a[0] == 0 && a[1] == 0 && a[2] == 0 ? ST_DEAD : ST_TUNED]++;
    }
}
static int state_same(const motion_state *a, const PnMotion *b) {
    float acc[3], gyro[3], angle[3], dir[9], acc2[3], gyro2[3], angle2[3], dir2[9];
    motion_fill(a, acc, gyro, angle, dir); pn_hz_motion_fill(b, acc2, gyro2, angle2, dir2);
    return same(&a->R[0][0], &b->to_world[0][0], 9) && same(acc, acc2, 3) && same(gyro, gyro2, 3) && same(angle, angle2, 3) && same(dir, dir2, 9) && a->primed == b->primed;
}
static void runs(void) {
    static const float odd[] = {NAN, INFINITY, -INFINITY, 0, -0.f, 1e-30f, 1e30f};
    static const char *const axes[] = {NULL, "x,-z,y", "y,x,z", "-x,y,z", "z,x,y"};
    for (int r = 0; r < 20000; r++) {
        motion_map ma; PnMotionMap mb; const char *ax = axes[rnd() % 5]; motion_map_parse(&ma, ax); pn_hz_motion_map(ax, &mb);
        if (rnd() % 4 == 0) ma.acc_sign = mb.acc_sign = -1;
        motion_state a; motion_reset(&a); PnMotion b = pn_hz_motion_start(); CHECK(state_same(&a, &b), "the start");
        int wild = r % 10 == 0, rest = r % 7 == 0; float gain = rnd() % 5 ? 0.5f : 0, tilt = frnd((float)M_PI), g[3] = {sinf(tilt), 0, -cosf(tilt)}, turn = rnd() & 1 ? 0.3f : 12;
        if (rnd() % 3 == 0) { g[0] = g[1] = g[2] = 0; g[rnd() % 3] = rnd() & 1 ? 1 : -1; }
        for (int i = 0; i < 200; i++) {
            float shake = rnd() % 3 ? 0.03f : 0.6f, acc[3], rot[3], dt = i ? 1.f / (float)(60 + rnd() % 400) : 0;
            for (int k = 0; k < 3; k++) { acc[k] = g[k] + (rest ? 0 : frnd(shake)); rot[k] = rest ? 0 : frnd(turn); }
            if (rnd() % 50 == 0) dt = rnd() & 1 ? 0.25f + (float)(rnd() % 3) * 0.1f : -(float)(rnd() % 2);
            if (wild && rnd() % 60 == 0) { *(rnd() & 1 ? &acc[rnd() % 3] : &rot[rnd() % 3]) = odd[rnd() % 7]; if (rnd() % 4 == 0) dt = NAN; }
            float n = sqrtf(acc[0] * acc[0] + acc[1] * acc[1] + acc[2] * acc[2]);
            if (!i) seen[n > 0.5f && n < 1.5f ? fabsf(ma.sign[1] * acc[ma.src[1]] / n) > 0.99f ? ST_UPRIGHT : ST_PRIMED : ST_NO_GRAVITY]++;
            else if (dt <= 0 || dt > 0.25f) seen[ST_GAP]++;
            else seen[fabsf(n - 1) < 0.1f ? gain > 0 ? ST_PULLED : ST_STILL : ST_UNTRUSTED]++;
            motion_update(&a, &ma, acc, rot, dt, gain); pn_hz_motion_update(&b, &mb, acc, rot, dt, gain);
            seen[ST_ODD] += a.R[0][0] != a.R[0][0];
            CHECK(state_same(&a, &b), "run %d, sample %d: C x axis %a %a %a, Rust %a %a %a", r, i, a.R[0][0], a.R[1][0], a.R[2][0], b.to_world[0][0], b.to_world[1][0], b.to_world[2][0]);
        }
    }
}

int main(void) {
    maps(); shapes(); runs();
    for (int i = 0; i < ST_N; i++) if (!seen[i]) { printf("FAIL never seen: %s\n", st_name[i]); nf++; }
    for (int i = 0; i < ST_N; i++) printf("%s%s %ld", i ? ", " : "", st_name[i], seen[i]);
    printf("\n%s\n", nf ? "FAILED" : "ok"); return nf != 0;
}
