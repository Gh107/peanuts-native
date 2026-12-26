// crates/rt-horizon/src/movie_colour.rs, the colour space an H.264 SPS declares, by the SDK decoder's rule (nv12-colorspace): SPS built here bit by bit
#include "../../include/pn_horizon.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

typedef struct { uint8_t raw[256]; size_t bit; } bw;
static void put(bw *w, unsigned v, int k) { while (k-- > 0) { if (v >> k & 1) w->raw[w->bit >> 3] |= 0x80 >> (w->bit & 7); w->bit++; } }
static void ue(bw *w, unsigned v) { int z = 0; while ((v + 1) >> (z + 1)) z++; put(w, 0, z); put(w, v + 1, z + 1); }
static size_t nal(const bw *w, uint8_t *out) {   // the RBSP with its stop bit, emulation prevention bytes added, behind the header byte 0x67
    bw t = *w; put(&t, 1, 1); size_t n = (t.bit + 7) / 8, o = 0; int zeros = 0; out[o++] = 0x67;
    for (size_t i = 0; i < n; i++) { if (zeros >= 2 && t.raw[i] <= 3) { out[o++] = 3; zeros = 0; } out[o++] = t.raw[i]; zeros = t.raw[i] ? 0 : zeros + 1; }
    return o;
}
// profile 100 (scaling lists) or 66; the VUI with its signal type when sig, its colour description when desc
static size_t sps(uint8_t *out, int high, int vui, int sig, int full, int desc, int prim, int trc, int mat) {
    bw w; memset(&w, 0, sizeof w);
    put(&w, high ? 100 : 66, 8); put(&w, 0, 16); ue(&w, 0);
    if (high) { ue(&w, 1); ue(&w, 0); ue(&w, 0); put(&w, 0, 1); put(&w, 1, 1); for (int i = 0; i < 8; i++) { put(&w, i == 1 || i == 6, 1); if (i == 1 || i == 6) for (int j = 0; j < (i < 6 ? 16 : 64); j++) ue(&w, j ? 0 : 2); } }
    ue(&w, 0); ue(&w, 1); put(&w, 1, 1); ue(&w, 0); ue(&w, 0); ue(&w, 0);   // log2_max_frame_num, poc type 1 (always zero, two offsets, a cycle of 0)
    ue(&w, 4); put(&w, 0, 1); ue(&w, 119); ue(&w, 67); put(&w, 1, 1); put(&w, 1, 1);   // 1920 x 1088
    put(&w, 1, 1); ue(&w, 0); ue(&w, 0); ue(&w, 0); ue(&w, 4);   // cropped to 1080
    put(&w, vui, 1);
    if (vui) {
        put(&w, 1, 1); put(&w, 255, 8); put(&w, 0, 32);   // Extended_SAR 0:0, all zero bits (the emulation prevention bytes)
        put(&w, 0, 1); put(&w, sig, 1);
        if (sig) { put(&w, 5, 3); put(&w, full, 1); put(&w, desc, 1); if (desc) { put(&w, prim, 8); put(&w, trc, 8); put(&w, mat, 8); } }
        put(&w, 0, 1); put(&w, 0, 1); put(&w, 0, 1); put(&w, 0, 1);
    }
    return nal(&w, out);
}
static void check(int high, int vui, int sig, int full, int desc, int prim, int trc, int mat, int want_cs, int want_full) {
    uint8_t b[300]; size_t n = sps(b, high, vui, sig, full, desc, prim, trc, mat); int cs = -1, f = -1;
    int ok = pn_hz_movie_h264_colour(b, n, &cs, &f);
    if (!ok || cs != want_cs || f != want_full) { printf("FAIL high %d vui %d sig %d full %d desc %d %d/%d/%d: ok %d cs %d full %d\n", high, vui, sig, full, desc, prim, trc, mat, ok, cs, f); assert(0); }
}
int main(void) {
    for (int high = 0; high < 2; high++) {
        check(high, 0, 0, 0, 0, 0, 0, 0, 0, 0);       // no VUI: BT.601 limited, whatever the size (the SDK's decoder; MediaCodec says BT.709 for HD; Devil May Cry 3's movies, #975)
        check(high, 1, 1, 1, 0, 0, 0, 0, 0, 1);       // full range, no colour description: BT.601 full
        check(high, 1, 1, 0, 1, 1, 1, 1, 1, 0);       // BT.709 declared: 709 limited
        check(high, 1, 1, 1, 1, 1, 13, 1, 1, 1);      // sRGB transfer counts as 709 too
        check(high, 1, 1, 0, 1, 1, 6, 1, 0, 0);       // matrix 709 with transfer 601: BT.601 (all three must say 709)
        check(high, 1, 1, 0, 1, 2, 2, 1, 0, 0);       // matrix 709, primaries unspecified: BT.601
        check(high, 1, 1, 0, 1, 9, 14, 9, 2, 0);      // BT.2020
        check(high, 1, 0, 0, 0, 0, 0, 0, 0, 0);       // a VUI without signal type
    }
    uint8_t cut[4] = {0x67, 100, 0, 0}; int cs, f; assert(!pn_hz_movie_h264_colour(cut, sizeof cut, &cs, &f));   // too short: not read
    puts("movie VUI: the SPS colour space by the SDK decoder's rule (BT.601 unless all three say 709, range from the flag, no size rule), scaling lists, emulation prevention, short SPS passed");
    return 0;
}
