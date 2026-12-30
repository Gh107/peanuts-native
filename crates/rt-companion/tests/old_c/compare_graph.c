// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-companion/src/graph.rs against the C it was ported from (old_graph.h): the same frames, blocks and settings to both, and the same pixels from each,
// in the launcher's block (what lies between its rows too) and in the copy the overlay gets. It also fails when a case was never reached.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "old_graph.h"
#include "../../../../archive/c-reference/engine/peanuts/peanuts_graph.h"
#include "pn_core_host_api.h"
void Java_dev_peanuts_Bridge_graphRect(void *, void *, int32_t, int32_t, int32_t, int32_t);
void Java_dev_peanuts_Bridge_graphPlain(void *, void *, uint8_t);
void Java_dev_peanuts_Bridge_graphSolid(void *, void *, uint8_t);
void Java_dev_peanuts_Bridge_graphBars(void *, void *, int32_t);
void Java_dev_peanuts_Bridge_overlayCorner(void *, void *, int32_t);

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static int upto(int lo, int hi) { return lo + (int)(rnd() % (uint64_t)(hi - lo + 1)); }
enum { MW = 210, MH = 60, PAD = 24, BYTES = (MW * 4 + PAD) * MH };
typedef struct { int calls, w, h, stride; uint8_t px[BYTES]; } seen_t;
static seen_t a, b; static int state;
static int keep(seen_t *s, int slot, const void *px, int w, int h, int stride) {
    s->calls += slot == 1 ? 1 : 1000; s->w = w; s->h = h; s->stride = stride; memcpy(s->px, px, (size_t)stride * h); return 1;
}
static int old_state(void) { return state; }
static int old_set(int slot, const void *px, int w, int h, int stride) { return keep(&a, slot, px, w, h, stride); }
static int new_set(int slot, const void *px, int w, int h, int stride) { return keep(&b, slot, px, w, h, stride); }

static long nf;
#define CHECK(c, ...) do { if (!(c) && nf++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
enum { ST_SHOWN, ST_HIDDEN, ST_NO_FIT, ST_DROPPED, ST_SHIFTED, ST_CLEAR, ST_FEW, ST_WRAPPED, ST_PADDED, ST_WIDE, ST_NARROW, ST_LEFT, ST_N };
static const char *const st_name[ST_N] = {"a frame shown", "no overlay", "a box that does not fit", "a dropped block", "a moved margin", "a block all clear", "too few frames",
    "a full ring", "padded rows", "wide columns", "more columns than pixels", "a box at the left edge"};
static long seen[ST_N];
static uint64_t now = 1; static int frames;

static void push(int n) {   // intervals around a pace, with equal ones, slow ones, 0 and pauses
    uint64_t pace = (uint64_t)upto(1, 60000) * 1000;
    while (n--) {
        int k = upto(0, 19); uint64_t d = k < 8 ? pace : k < 15 ? pace * (uint64_t)upto(50, 260) / 100 : k < 18 ? rnd() % 100000000 : k == 18 ? 0 : 1000000001;
        now += d; if (d <= 1000000000) frames++;
        pn_ft_push(now);
    }
}
static void frame(void) {
    memset(&a, 0, sizeof a); memset(&b, 0, sizeof b);
    pn_graph_frame_old(); pn_graph_frame(new_set, old_state);
    CHECK(!memcmp(&a, &b, sizeof a), "the overlay's copy: C %d call(s) %dx%d, Rust %d call(s) %dx%d", a.calls, a.w, a.h, b.calls, b.w, b.h);
    seen[ST_SHOWN] += a.calls == 1; seen[ST_HIDDEN] += state < 0; seen[ST_NO_FIT] += !a.calls && state >= 0 && gr_copy;
}
static void settings(void) {
    int plain = upto(0, 1), solid = upto(0, 1), bars = upto(0, 3) ? upto(1, 48) : upto(-2, 60), corner = upto(-1, 8);
    pn_graph_plain(plain); Java_dev_peanuts_Bridge_graphPlain(NULL, NULL, (uint8_t)plain);
    pn_graph_solid(solid); Java_dev_peanuts_Bridge_graphSolid(NULL, NULL, (uint8_t)solid);
    pn_graph_bars(bars); Java_dev_peanuts_Bridge_graphBars(NULL, NULL, bars);
    pn_graph_corner(corner); Java_dev_peanuts_Bridge_overlayCorner(NULL, NULL, corner);
    for (int s = -1; s < 4; s++) for (int d = 0; d < 4; d++) CHECK(old_ovl_corner(s, d) == peanuts_ovl_corner(s, d), "corner %d of slot %d", corner, s);
}
static void rect(int w, int h) {
    int x = upto(0, w - 1), y = upto(0, h - 1), rw = upto(1, w - x), rh = upto(1, h - y);
    if (!upto(0, 5)) { x = 0; rw = w; }
    if (!upto(0, 5)) { x = upto(-3, w + 3); y = upto(-3, h + 3); rw = upto(-1, w + 3); rh = upto(-1, h + 3); }
    pn_graph_rect(x, y, rw, rh); Java_dev_peanuts_Bridge_graphRect(NULL, NULL, x, y, rw, rh);
    if (rw > 0 && rh > 0) { int n = atomic_load(&gr_bars); seen[ST_WIDE] += rw > 3 * n; seen[ST_NARROW] += rw < n; seen[ST_LEFT] += x >= 0 && x < 2; }
}
static void block(void) {
    static uint8_t pa[BYTES], pb[BYTES];
    int w = upto(1, MW), h = upto(1, MH), pad = upto(0, 2) ? 0 : upto(0, PAD), stride = w * 4 + pad, slot = upto(0, 9) ? 1 : upto(-1, 3), drop = !upto(0, 19);
    int clear = upto(0, 2) ? 0 : upto(0, h);
    rect(w, h);
    for (int i = 0; i < stride * h; i++) pa[i] = (uint8_t)rnd();
    for (int r = 0; r < clear; r++) for (int c = 0; c < w; c++) pa[r * stride + c * 4 + 3] = 0;   // the launcher's margin
    memcpy(pb, pa, sizeof pa);
    int k = drop ? upto(0, 3) : -1;
    void *qa = k == 0 ? NULL : pa, *qb = k == 0 ? NULL : pb;
    int bw = k == 1 ? upto(-1, 0) : w, bh = k == 2 ? upto(-1, 0) : h, bs = k == 3 ? w * 4 - 1 : stride;
    old_ovl_block(slot, qa, bw, bh, bs); peanuts_ovl_block(slot, qb, bw, bh, bs);
    CHECK(!memcmp(pa, pb, sizeof pa), "block %dx%d stride %d slot %d, %d clear rows", w, h, stride, slot, clear);
    seen[ST_PADDED] += pad > 0;
    if (slot == 1) { seen[ST_DROPPED] += drop; seen[ST_SHIFTED] += !drop && gr_shift > 0; seen[ST_CLEAR] += !drop && clear == h; }
}
int main(void) {
    for (int run = 0; run < 120; run++) {
        pn_ft_reset(); frames = -1;
        for (int i = 0; i < 100; i++) {
            push(!upto(0, 30) ? 600 : upto(0, 6)); seen[ST_FEW] += frames < 10; seen[ST_WRAPPED] += frames > 512;
            if (!upto(0, 3)) settings();
            if (!upto(0, 1)) block();
            else if (!upto(0, 3) && gr_copy) rect(gr_w, gr_h);   // the box may move before the next block
            state = upto(0, 9) ? upto(0, 1) : -1;
            frame();
        }
    }
    pn_graph_frame(NULL, NULL); pn_graph_frame(NULL, old_state); state = -1; b.calls = 0; pn_graph_frame(new_set, NULL);   // no overlay; no state: shown
    CHECK(b.calls == (gr_copy && rect_ok()), "without a state: %d call(s)", b.calls);
    for (int i = 0; i < ST_N; i++) { printf("%-26s %ld\n", st_name[i], seen[i]); CHECK(seen[i], "never reached: %s", st_name[i]); }
    printf(nf ? "%ld FAILED\n" : "all the same\n", nf);
    return nf != 0;
}
