// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/gamepad.rs against the C it was ported from (old_gamepad.h): random maps, key and axis events and stick settings to both. Built and run by
// tests/test_gamepad_old_c.py. Built with fused multiply-adds (as the arm64 host was) the old C's sticks can round the other way: -DSTICK_SLACK=1 takes one step of
// 32767 as the same and counts them.
#include <stdio.h>
#include <stdlib.h>
#include "pn_horizon.h"
#include "old_gamepad.h"
#ifndef STICK_SLACK
#define STICK_SLACK 0
#endif

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed; static long reads, off_by_one, tilted, taken, unread, eaten, shared, z_sticks, z_triggers;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

// Keep random inputs in the shared grammar. Android-style whitespace is compared separately below.
static const char *const odd[] = {"", " ", "=", "BUTTON_A", "BUTTON_A=", "=A", "BUTTON_A=a", "BUTTON_B=NONEX", "BUTTON_AA=A", "DPAD_UP=U P", " DPAD_UP=UP", "BUTTON_A=A=B", "BUTTON_MODE=A",
    "a very long entry that is not one and does not fit in the buffer the caller gave for it"};
static void spec_of(char *s, size_t size) {
    size_t n = 0; s[0] = 0;
    for (unsigned k = R(8); k--;) {
        const char *to = R(8) ? nxin_switch_names[R(16)] : "NONE";
        int w = R(5) ? snprintf(s + n, size - n, "%s=%s", nxin_src_names[R(NXIN_SRC_N)], to) : snprintf(s + n, size - n, "%s", odd[R(sizeof odd / sizeof *odd)]);
        n += (size_t)w;
        if (k || !R(4)) n += (size_t)snprintf(s + n, size - n, "%s", R(4) ? "," : R(2) ? ", " : ",,");
    }
}
static int same_map(const nxin_map *a, const PnGamepadMap *b) { return a->set == b->set && !memcmp(a->to, b->to, sizeof a->to); }
static float value(void) {
    switch (R(12)) {
    case 0: return 0; case 1: return 1; case 2: return -1; case 3: return NAN; case 4: return 0.5f; case 5: return 0.4f; case 6: return -0.5f;
    case 7: return ((int)R(4001) - 2000) / 500.0f;
    default: return ((int)R(2000001) - 1000000) / 1e6f;
    }
}
static float setting(float most) { switch (R(8)) { case 0: return 0; case 1: return -1; case 2: return NAN; case 3: return most * 2; default: return R(1000001) / 1e6f * most; } }
static int key(void) { return R(5) ? (R(5) ? 96 + (int)R(15) : 19 + (int)R(5)) : (int)R(320) - 10; }
static int axis_of(void) { return R(8) ? (int)R(24) : (int)R(60) - 10; }
static void same_stick(int32_t a, int32_t b, const char *which, long i) {
    if (labs((long)a - b) == 1) off_by_one++;
    SAME(labs((long)a - b) <= STICK_SLACK, "read %ld: %s %d %d", i, which, a, b);
}

int main(void) {
    // The old parser only skips leading spaces. Give it the equivalent unpadded map.
    nxin_map old_map;
    PnGamepadMap map;
    char old_bad[64], bad[64];
    int old_count = nxin_map_parse(&old_map, "DPAD_UP=UP,BUTTON_A=NONE,BUTTON_B=bad", old_bad, sizeof old_bad);
    int count = pn_hz_gamepad_map_parse(&map, "DPAD_UP=UP ,\t,\rBUTTON_A = NONE\n,BUTTON_B=bad", bad, sizeof bad);
    SAME(count == old_count && same_map(&old_map, &map) && !strcmp(old_bad, bad), "map with whitespace");
    for (unsigned i = 0; i < 16; i++) SAME(!strcmp(nxin_switch_names[i], pn_hz_gamepad_button_name(i)), "name %u", i);
    SAME(!pn_hz_gamepad_button_name(16), "a 17th name");
    for (long i = 0; i < 1500000; i++) {
        char s[1024], bad_a[64], bad_b[64]; nxin_map a[2], over_a; PnGamepadMap b[2], over_b;
        for (int k = 0; k < 2; k++) {
            size_t size = R(4) ? sizeof bad_a : R(5); memset(bad_a, 7, sizeof bad_a); memset(bad_b, 7, sizeof bad_b);
            spec_of(s, sizeof s);
            const char *spec = R(50) ? s : NULL;
            int ta = nxin_map_parse(&a[k], spec, bad_a, size), tb = pn_hz_gamepad_map_parse(&b[k], spec, bad_b, size);
            SAME(ta == tb && same_map(&a[k], &b[k]) && !memcmp(bad_a, bad_b, sizeof bad_a), "map \"%s\": %d %d", s, ta, tb);
            taken += ta; unread += size && *bad_a;
        }
        int base = R(4) != 0, own = R(4) != 0, mapped = R(4) != 0;
        nxin_map_over(&over_a, base ? &a[0] : NULL, own ? &a[1] : NULL); pn_hz_gamepad_map_over(&over_b, base ? &b[0] : NULL, own ? &b[1] : NULL);
        SAME(same_map(&over_a, &over_b), "map %ld over another", i);
        nxin_pad p = {.map = mapped ? &over_a : NULL}; PnGamepad q = {.map = mapped ? &over_b : NULL};
        int labelled = (int)R(5) - 1, held[NXIN_SRC_N] = {0};   // held: the key of each source that is down
        for (int step = 0; step < 6; step++) {
            int k = key(), down = (int)R(2), src = nxin_src_of_key(k);
            SAME(nxin_pad_button(&p, k, labelled) == pn_hz_gamepad_button(&q, k, labelled), "button of key %d", k);
            SAME((nxin_key_button(k, 0) || (p.map && src >= 0 && (p.map->set & (1u << src)))) == pn_hz_gamepad_has_key(q.map, k), "key %d is the pad's", k);   // nxhost_input_key's test
            if (src >= 0) held[src] = down ? k : 0;
            int ua = nxin_pad_key(&p, k, down, labelled); uint64_t c = p.keys;
            for (int j = 0; j < NXIN_SRC_N; j++) if (held[j]) p.keys |= nxin_pad_button(&p, held[j], labelled);   // the C let a button go with the first of its keys, though another still held it
            shared += c != p.keys;
            int ub = pn_hz_gamepad_key(&q, k, down, labelled);
            SAME(!!ua == ub && p.keys == q.keys, "key %d: %d %d", k, ua, ub);
            eaten += ua && !nxin_pad_button(&p, k, labelled);
            int axes[8], n = (int)R(9); float v[8]; for (int j = 0; j < n; j++) { axes[j] = axis_of(); v[j] = value(); }
            if (n >= 4 && R(2)) {   // Z / RZ beside RX / RY, often at rest: the triggers or the stick
                static const int right[4] = {AA_Z, AA_RZ, AA_RX, AA_RY}; int rest = (int)R(3), at = (int)R(4);
                if (R(4)) n = 4;
                for (int j = 0; j < 4; j++) { axes[j] = right[(j + at) % 4]; if (rest && (axes[j] == AA_Z || axes[j] == AA_RZ)) v[j] = (rest == 1 ? -1 : 0) + ((int)R(241) - 120) / 1000.0f; }
            }
            ua = nxin_pad_axes(&p, axes, v, n); ub = pn_hz_gamepad_axes(&q, axes, v, n);
            SAME(!!ua == ub && p.lx == q.lx && p.ly == q.ly && p.rx == q.rx && p.ry == q.ry && p.hat_x == q.hat_x && p.hat_y == q.hat_y && p.lt == q.lt && p.rt == q.rt && p.z_kind == q.z_kind, "axes %ld", i);
            z_sticks += p.z_kind == NXIN_Z_STICK; z_triggers += p.z_kind == NXIN_Z_TRIGGERS;
            nxin_sticks sa = {{setting(1), setting(1)}, {setting(1), setting(1)}, {setting(1.6f), setting(1.6f)}, (int)R(4)};
            PnGamepadSticks sb = {{sa.dz[0], sa.dz[1]}, {sa.anti[0], sa.anti[1]}, {sa.range[0], sa.range[1]}, sa.invert};
            uint64_t buttons; int32_t lx, ly, rx, ry;
            nxin_pad_out_sticks(&p, &sa, &buttons, &lx, &ly, &rx, &ry); PnPadRead r = pn_hz_gamepad_read(&q, &sb);
            SAME(buttons == r.buttons && !!p.lt_on == q.lt_on && !!p.rt_on == q.rt_on, "read %ld: buttons %#llx %#llx", i, (unsigned long long)buttons, (unsigned long long)r.buttons);
            same_stick(lx, r.axes[0], "left x", i); same_stick(ly, r.axes[1], "left y", i); same_stick(rx, r.axes[2], "right x", i); same_stick(ry, r.axes[3], "right y", i);
            reads++; tilted += lx && ly;
        }
    }
    if (!taken || !unread || !eaten || !shared || !tilted || !z_sticks || !z_triggers) { printf("a case was never reached: %ld %ld %ld %ld %ld %ld %ld\n", taken, unread, eaten, shared, tilted, z_sticks, z_triggers); failed++; }
    printf("gamepad: %ld reads, %ld stick values one step apart: %s\n", reads, off_by_one, failed ? "FAILED" : "matches the C reference");
    return failed != 0;
}
