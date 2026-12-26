// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-texture/src/upload_rows.rs against the C it was ported from (old_vka_gwrows.h, called as vka_tex.c upload_gw_rows did): the rows of random buffer textures that a done
// write covers, alone and with writes still pending in the ledger. The pending ones go through the old C one by one. Built and run by tests/test_gw_rows.py.
#include "old_vka_gwrows.h"
#include "pn_texture.h"
#include <stdio.h>

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
#define R(n) (rnd() % (uint64_t)(n))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

int main(void) {
    long uploads = 0, none = 0, widened = 0; enum { FILL = 1 };
    for (int i = 0; i < 1000000; i++) {
        uint64_t a = 0x10000 + R(4096), size = 1 + R(5000), pitch = R(50) ? 1 + R(300) : 0;
        uint32_t rows = pitch ? (uint32_t)((size + pitch - 1) / pitch) : 4; if (!R(4)) rows = (uint32_t)R(rows + 3);
        uint64_t lo = UINT64_MAX, hi = 0, off = 0, n = 0, cap = 1u << 20, was = cap; uint32_t r0 = 0, r1 = 0;
        uint64_t w = a - 3000 + R(12000), we = R(20) ? w + R(2000) : w - R(50);
        gwr_add(&lo, &hi, a, size, w, we);
        uint64_t l0 = lo, h0 = hi;
        PnTexGw *gw = R(4) ? NULL : pn_tex_gw_new();
        for (int k = gw ? (int)R(5) : 0; k > 0; k--) {
            uint64_t p = a - 3000 + R(12000), pn = 1 + R(1500), fence = 1 + R(10);
            pn_tex_gw_add(gw, FILL, p, pn, 0, 7, NULL); uint64_t seq = pn_tex_gw_seq(gw);
            pn_tex_gw_commit(gw, fence);
            if (fence <= 5) continue;   // done, too
            gwr_add(&lo, &hi, a, size, p, p + pn);
            if (p < a + size && p + pn > a && seq - 1 < cap) cap = seq - 1;
        }
        int old = gwr_rows(lo, hi, pitch, rows, size, &r0, &r1, &off, &n);
        PnTexRows r = {0, 0, 0, 0};
        bool now = pn_tex_gw_rows_locked(gw, a, size, 5, w, we, pitch, rows, &was, &r);
        SAME(!!old == now, "storage %llu, pitch %llu, %u rows: %d, %d", (unsigned long long)size, (unsigned long long)pitch, rows, old, now);
        SAME(was == cap, "cap %llu, %llu", (unsigned long long)cap, (unsigned long long)was);
        SAME(r.first == r0 && r.end == r1 && r.offset == off && r.bytes == n, "rows %u-%u, %u-%u", r0, r1, r.first, r.end);
        uploads += now; none += !now; widened += lo != l0 || hi != h0;
        if (gw) pn_tex_gw_free(gw);
    }
    printf("%ld uploads, %ld without one, %ld widened by a pending write: %d differ\n", uploads, none, widened, failed);
    return failed != 0 || !uploads || !none || !widened;
}
