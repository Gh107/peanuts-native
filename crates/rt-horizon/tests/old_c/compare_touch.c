// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/touch.rs against the C it was ported from (old_touch.h): the same fingers and reads to both, and the same bytes from each.
// Built with -ffp-contract=off (tests/test_touch_old_c.py): Rust never fuses a multiply and an add, and C may. It also fails when a case was never reached.
#include <stdio.h>
#include "old_touch.h"
#include "pn_horizon.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static float at(void) { return (float)(rnd() % 1024) / 1024.f; }
static long nf;
#define CHECK(c, ...) do { if (!(c) && nf++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
static long seen[10], dirs[5], starts, ends, full, doubles, mixed, after_tap, after_swipe;
static uint64_t g_now;
static void old_read(void *s, int n) { touch_fill_n(s, n, g_now); }
static void new_read(void *s, int n) { pn_hz_touch_read(s, n, g_now); }

// The C gave a kept read as it was, also to a call with room for fewer or more touch points than it was read with: a count past the room, or an older read's points behind the count.
static void fit(uint8_t *states, int N, int n) {
    size_t size = 0x10 + 0x28 * (size_t)N;
    for (int i = 0; i < n && i < 16; i++) {
        uint8_t *s = states + size * (size_t)i, was[0x290]; int32_t count; memcpy(was, s, size); memcpy(&count, s + 8, 4);
        if (count > N) { count = N; memcpy(s + 8, &count, 4); }
        memset(s + 0x10 + 0x28 * (size_t)count, 0, 0x28 * (size_t)(N - count));
        mixed += memcmp(was, s, size) != 0;
    }
}

static void push(const dm_touch *t, int n) { touch_apply(t, n); pn_hz_touch_set((const PnTouch *)t, n); }
static void reads(long r) {
    static uint8_t a[17][0x290], b[17][0x290];
    static const int room[] = {1, 2, 3, 5, 10, 16};
    memset(a, 0xee, sizeof a); memset(b, 0xee, sizeof b);
    int N = room[rnd() % 6], n = (int)(rnd() % 19) - 1, x, y;
    if (rnd() & 1) { x = touch_fill_n(a, N, g_now); y = pn_hz_touch_read(b, N, g_now); }
    else { x = touch_history(a, N, n, old_read); fit(a[0], N, n); y = pn_hz_touch_history(b, N, n, new_read); }
    CHECK(x == y && !memcmp(a, b, sizeof a), "touch states, step %ld, N %d n %d: C %d, Rust %d", r, N, n, x, y);
    int32_t cnt; memcpy(&cnt, a[0] + 8, 4);
    if (cnt == N) full++;
    if (cnt > 0 && cnt <= 16) { uint32_t v; memcpy(&v, a[0] + 0x18, 4); starts += v & 1; ends += v >> 1 & 1; }
}
static void gestures(long r) {
    static uint8_t a[17 * 0x60 + 1], b[17 * 0x60 + 1];
    memset(a, 0xee, sizeof a); memset(b, 0xee, sizeof b);
    int n = rnd() % 8 ? 16 : (int)(rnd() % 20) - 1; bool added; uint64_t w = g_gw;
    // Tap and Swipe keep their final points for reporting. Only a new contact starts
    // from zero active fingers. Otherwise the old C still needs g_glast.n for Complete.
    int prev = w ? g_gr[(w - 1) % 16].type : GT_IDLE;
    if (n > 0 && (prev == GT_TAP || prev == GT_SWIPE)) {
        for (int id = 0; id < 16; id++) {
            if (g_gf[id].down || g_gf[id].pend) {
                g_glast.n = 0;
                if (prev == GT_TAP) after_tap++; else after_swipe++;
                break;
            }
        }
    }
    int x = gesture_fill(a + 1, n, g_now), y = pn_hz_gestures_read((PnGestureState *)(b + 1), n, g_now, &added);   // (at an odd address: a game's array may lie anywhere)
    // The port also follows a finger-count Cancel with Idle if all fingers lifted. The old C only forces a sample after a release Cancel.
    // Schedule that sample in the reference too. The full history and added flag below still have to match on every read.
    if (g_gw != w && g_gr[w % 16].type == GT_CANCEL) g_gforce = 1;
    CHECK(x == y && !memcmp(a, b, sizeof a), "gestures, step %ld, n %d: C %d, Rust %d", r, n, x, y);
    CHECK(added == (g_gw != w), "a new gesture, step %ld", r);
    if (g_gw != w) { const gesture_state *s = &g_gr[w % 16]; seen[s->type]++; dirs[s->dir]++; doubles += s->attr >> 8 & 1; }
}

int main(void) {
    static const float odd[] = {-1, -0.f, 0, 0.99999f, 1, 1.5f, 1e9f, -1e9f};
    dm_touch t[20]; int n = 0;
    g_now = 1;
    for (long r = 0; r < 3000000; r++) {
        uint64_t k = rnd() % 16;
        if (k < 3) { n = (int)(rnd() % 4); for (int i = 0; i < n; i++) t[i] = (dm_touch){(uint32_t)i, at(), at()}; }                       // other fingers
        else if (k < 5) n = 0;                                                                                                              // all lifted
        else if (k < 9) for (int i = 0; i < n; i++) { t[i].x += (at() - .5f) * .02f; t[i].y += (at() - .5f) * .02f; }                        // a wobble
        else if (k < 11) for (int i = 0; i < n; i++) { t[i].x += (at() - .5f) * .3f; t[i].y += (at() - .5f) * .3f; }                         // a move
        else if (k == 11 && rnd() % 16 == 0) { n = (int)(rnd() % 21); for (int i = 0; i < n; i++) t[i] = (dm_touch){(uint32_t)(rnd() % 18), rnd() % 4 ? at() : odd[rnd() % 8], at()}; }
        push(t, n);
        g_now += rnd() % 32 ? rnd() % 40000000 : rnd() % 1200000000;
        if (rnd() % 4) gestures(r);
        if (rnd() % 4) reads(r);
    }
    static const char *const name[10] = {"idle", "complete", "cancel", "touch", "press", "tap", "pan", "swipe", "pinch", "rotate"};
    for (int i = 0; i < 10; i++) { printf("  %s: %ld\n", name[i], seen[i]); CHECK(seen[i], "no gesture '%s'", name[i]); }
    for (int i = 1; i < 5; i++) CHECK(dirs[i], "no swipe in direction %d", i);
    CHECK(after_tap && after_swipe, "new contacts after tap %ld, after swipe %ld", after_tap, after_swipe);
    CHECK(starts && ends && full && doubles && mixed, "starts %ld, ends %ld, full reads %ld, double taps %ld, reads of another room %ld", starts, ends, full, doubles, mixed);
    printf("touch: %ld different\n", nf);
    return nf != 0;
}
