// SPDX-License-Identifier: GPL-3.0-only
// The texel buffer and storage alias rules of rt-texture against the C they were (old_vka_tbuf.h, old_vka_csalias.h): the same random operations on both, and the
// same answers and tables after every one. It also fails when a state such as a full table was not reached. Built and run by tests/test_texel_buffers_old_c.py.
#include <stdio.h>
#include "old_vka_tbuf.h"
#define vka_csa_bind old_csa_bind
#define vka_csa_key old_csa_key
#include "old_vka_csalias.h"
#undef vka_csa_bind
#undef vka_csa_key
#include "pn_texture.h"
static uint64_t rs = 88172645463325252ull; static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static long nf; static uint64_t cnt[32];
#define SAME(c, ...) do { if (!(c)) { if (nf++ < 10) { printf("DIFF %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } } while (0)
_Static_assert(sizeof(vktb_static) == sizeof(PnTbufStatic), "entry"); _Static_assert(sizeof(vktb_stable) == sizeof(PnTbufStatics), "table");
_Static_assert(sizeof(vktb_memo) == sizeof(PnTbufMemo), "memo"); _Static_assert(sizeof(old_csa_bind) == sizeof(vka_csa_bind), "bind"); _Static_assert(sizeof(old_csa_key) == sizeof(vka_csa_key), "key");
static void paths(void) {
    for (int k = 0; k < 400000; k++) {
        static const uint64_t s[] = {0, 1, 1u << 20, (1u << 20) + 1, 1ull << 32, ~0ull}; uint64_t b = R(2) ? s[R(6)] : rnd() % (3u << 20); unsigned m = R(64);
        int c = vka_tbuf_path(m & 1, b, m >> 1 & 1, m >> 2 & 1, m >> 3 & 1, m >> 4 & 1, m >> 5 & 1), r = pn_tex_tbuf_path(m & 1, b, m >> 1 & 1, m >> 2 & 1, m >> 3 & 1, m >> 4 & 1, m >> 5 & 1);
        SAME(c == r, "path %u %llu %d %d", m, (unsigned long long)b, c, r); cnt[c]++;
        m = R(128); SAME(!!vka_tbuf_img_choice(m&1,m>>1&1,m>>2&1,m>>3&1,m>>4&1,m>>5&1,m>>6&1) == pn_tex_tbuf_img_choice(m&1,m>>1&1,m>>2&1,m>>3&1,m>>4&1,m>>5&1,m>>6&1), "img");
    }
}
static void memos(void) {
    static vktb_memo a; static PnTbufMemo b;
    for (int k = 0; k < 300000; k++) {
        int t = R(60); uint8_t d = R(3);
        switch (R(200) ? 1 + R(4) : 0) {
        case 0: vktb_memo_reset(&a); b.n = 0; break;
        case 1: SAME(vktb_memo_find(&a, t, d) == pn_tex_tbuf_memo_find(&b, t, d), "find"); break;
        case 2: { if (vktb_memo_find(&a, t, d) >= 0 && R(8)) break; int g = R(2), i = vktb_memo_put(&a, t, d, g), j = pn_tex_tbuf_memo_put(&b, t, d, g); SAME(i == j, "put"); cnt[4] += i < 0; break; }
        case 3: vktb_memo_fresh(&a, t, d); pn_tex_tbuf_memo_fresh(&b, t, d); break;
        case 4: { int i = vktb_memo_bind_gpu(&a, t, d); SAME(i == pn_tex_tbuf_memo_bind_gpu(&b, t, d), "bind"); cnt[5] += i; } }
        int eq = a.n == b.n; for (int i = 0; i < a.n; i++) eq &= a.e[i].tid == b.e[i].tid && a.e[i].dim == b.e[i].dim && a.e[i].gpu == b.e[i].gpu && a.e[i].fresh == b.e[i].fresh;
        SAME(eq, "memo state");
    }
}
static int table_same(const vktb_stable *a, const PnTbufStatics *b) {
    if (a->n != b->n || a->rebuilt_sub != b->rebuilt_sub || a->full != b->full || a->rebuilds != b->rebuilds || a->dropped != b->dropped) return 0;
    for (uint32_t i = 0; i < a->cap; i++) { const vktb_static *x = &a->e[i]; const PnTbufStatic *y = &b->e[i];
        if (x->addr != y->addr || x->n != y->n || x->stamp != y->stamp || x->sub != y->sub || x->gseq != y->gseq || x->quiet != y->quiet || x->writes != y->writes || x->state != y->state) return 0; }
    return 1;
}
static void tables(void) {
    enum { CAP = 64 }; static const uint32_t caps[] = {8, 32, 64};
    for (int seed = 0; seed < 60; seed++) {
        static vktb_static ea[CAP]; static PnTbufStatic eb[CAP]; memset(ea, 0, sizeof ea); memset(eb, 0, sizeof eb);
        uint32_t cap = caps[seed % 3], max = seed % 7 == 0 ? cap : cap * 7 / 8; uint64_t sub = 1, clock = 1, ring = 0x1000000; int pool = 4 + R(60);
        vktb_stable a = {ea, cap, max}; PnTbufStatics b = {eb, cap, max};
        for (int k = 0; k < 10000; k++) {
            if (!R(12)) sub += R(100) ? 1 : 70;
            uint64_t ad = R(10) ? 0x100000 + 256ull * R(pool) : (ring += 4096), n = 256 << R(2); int fa; bool fb;
            vktb_static *x = vktb_static_get(&a, ad, n, sub, &fa); PnTbufStatic *y = pn_tex_tbuf_static_get(&b, ad, n, sub, &fb);
            SAME(!x == !y && (!x || x - ea == y - eb) && fa == fb, "get"); cnt[6] += !x; cnt[7] += fa; if (!x || !y) { SAME(table_same(&a, &b), "state"); continue; }
            uint64_t gs = rnd(); x->gseq = y->gseq = gs; if (fa) { x->stamp = y->stamp = clock++; SAME(table_same(&a, &b), "state"); continue; }
            int w = !R(ad & 512 ? 6 : 400), g = !R(500), pa, was = x->state; bool pb;
            int i = vktb_static_step2(x, sub, w, g, &pa), j = pn_tex_tbuf_static_step(y, sub, w, g, &pb);
            SAME(i == j && pa == pb, "step"); if (pa) x->stamp = y->stamp = clock++;
            cnt[8] += i; cnt[9] += was == VKTS_WATCH && x->state == VKTS_DYNAMIC; cnt[10] += was == VKTS_STATIC && x->state == VKTS_DYNAMIC; cnt[11] += pa;
            SAME(table_same(&a, &b), "state");
        }
        cnt[12] += a.rebuilds; cnt[13] += a.dropped; cnt[14] += a.full;
    }
}
static void alias(void) {
    for (int k = 0; k < 300000; k++) {
        old_csa_bind a[12]; vka_csa_bind b[12]; int n = (int)R(14) - 1, mx = R(5); if (n > 12) n = 12;
        for (int i = 0; i < n; i++) { a[i] = (old_csa_bind){R(4), R(3), R(3), R(2), R(2), R(20) ? R(4) : ~0u - R(2), R(4)}; b[i] = (vka_csa_bind){a[i].serial, a[i].fmt, a[i].cls, a[i].rw, a[i].lv, a[i].ly0, a[i].nly}; }
        int x[12] = {0}, y[12] = {0}, p = vka_csa_find(a, n, x, mx), q = pn_tex_csa_find(b, n, y, mx);
        SAME(p == q && !memcmp(x, y, sizeof x), "csa_find %d %d", p, q); cnt[15] += p > 0; cnt[16] += p == mx && mx;
        old_csa_key s[8]; vka_csa_key t[8]; for (int i = 0; i < 9; i++) { old_csa_key z = {R(2), R(2), R(2), R(2), 1, 1, R(5), R(4) != 0}; if (i < 8) { s[i] = z; t[i] = (vka_csa_key){z.img_f, z.view_f, z.vt, z.w, z.h, z.layers, z.use, z.valid}; continue; }
            vka_csa_key u = {z.img_f, z.view_f, z.vt, z.w, z.h, z.layers, z.use, z.valid}; uint32_t m = R(4) ? R(256) & R(256) : 255 & ~(1u << R(9)); int m8 = R(9);
            int c = vka_csa_slot_find(s, m8, &z, m), d = pn_tex_csa_slot_find(t, m8, &u, m), e = vka_csa_slot_pick(s, m8, m), f = pn_tex_csa_slot_pick(t, m8, m);
            SAME(c == d && e == f, "slot %d %d %d %d", c, d, e, f); cnt[17] += c >= 0; cnt[18] += e < 0; cnt[19] += e >= 0 && s[e].valid; }
    }
}
int main(void) {
    paths(); memos(); tables(); alias();
    static const char *nm[] = {"path none", "place", "cpu", "gpu", "memo full", "memo bound", "table full", "fresh", "in place", "found refilled", "sent back", "protected", "rebuilds", "dropped", "full", "alias", "alias at max", "slot found", "no slot", "slot LRU"};
    for (int i = 0; i < 20; i++) if (!cnt[i]) { printf("never reached: %s\n", nm[i]); nf++; }
    if (nf) { printf("texel buffers: %ld FAILED\n", nf); return 1; }
    puts("texel buffers: as the old C");
    return 0;
}
