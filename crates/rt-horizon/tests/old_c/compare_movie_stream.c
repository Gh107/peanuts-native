// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/movie_stream.rs against the C it was ported from (old_movie_stream.h): VP9, VP8 and AV1 headers of random fields, whole, cut at every byte and with
// bits turned over, plain noise, and Ogg pages of every kind of length. Each input lies at the end of a heap block of its own size, so that a build with
// -fsanitize=address sees a read past it on either side. Built and run by tests/test_movie_stream_old_c.py.
#include "old_movie_stream.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static uint8_t buf[4096];
static int nbits;
static void put(uint32_t v, int n) {
    for (int i = n - 1; i >= 0; i--, nbits++) {
        if (!(nbits & 7)) buf[nbits >> 3] = 0;
        buf[nbits >> 3] |= (uint8_t)((v >> i & 1) << (7 - (nbits & 7)));
    }
}
static uint32_t any(int n) { uint32_t v = (uint32_t)rnd() & (n == 32 ? ~0u : (1u << n) - 1); put(v, n); return v; }
static int bytes(void) { return (nbits + 7) >> 3; }

static long sizes, records, units;
static void size_of(const char *what, const uint8_t *p, int n, int (*old)(const uint8_t *, int, int *, int *), bool (*new)(const uint8_t *, size_t, int32_t *, int32_t *)) {
    int w = -1, h = -1, x = -1, y = -1;
    int a = old(p, n, &w, &h);
    bool b = new(p, (size_t)n, &x, &y);
    SAME(a == b, "%s of %d bytes: %d, %d", what, n, a, b);
    if (a) SAME(w == x && h == y, "%s of %d bytes: %dx%d, %dx%d", what, n, w, h, x, y);
    else SAME(x == -1 && y == -1, "%s of %d bytes: a size with no answer", what, n);   // (the old VP9 reader left a width when the packet ended in the height)
    sizes += a;
}
static void one(const uint8_t *src, int n) {   // every reader on the same bytes
    uint8_t *p = malloc((size_t)n + !n);
    memcpy(p, src, (size_t)n);
    size_of("VP9", p, n, vp9_size, pn_hz_movie_vp9_size);
    size_of("VP8", p, n, vp8_size, pn_hz_movie_vp8_size);
    size_t la = 0, lb = 0;
    const uint8_t *a = find_seq(p, (size_t)n, &la), *b = pn_hz_movie_av1_sequence(p, (size_t)n, &lb);
    SAME(a == b && la == lb, "the sequence header of %d bytes: %td (%zu), %td (%zu)", n, a ? a - p : -1, la, b ? b - p : -1, lb);
    units += a != NULL;
    uint8_t ra[4] = {9, 9, 9, 9}, rb4[4] = {9, 9, 9, 9};
    int w = -1, h = -1, x = -1, y = -1;
    int oa = mav1_av1c(p, (size_t)n, ra, &w, &h);
    bool ob = pn_hz_movie_av1c(p, (size_t)n, rb4, &x, &y);
    SAME(oa == ob && !memcmp(ra, rb4, 4), "the record of %d bytes: %d, %d", n, oa, ob);
    if (oa) SAME(w == x && h == y, "the record of %d bytes: %dx%d, %dx%d", n, w, h, x, y);
    records += oa;
    free(p);
}
static void cuts_and_flips(void) {
    uint8_t whole[sizeof buf];
    int n = bytes();
    memcpy(whole, buf, (size_t)n);
    for (int cut = 0; cut <= n; cut++) one(whole, cut);
    for (int k = 0; k < 8 && n; k++) {
        int bit = (int)(rnd() % (unsigned)(n * 8));
        whole[bit >> 3] ^= (uint8_t)(1 << (bit & 7));
        one(whole, n);
    }
}

static void vp9(void) {
    nbits = 0;
    put(2, 2);
    int low = (int)any(1), high = (int)any(1);
    if (low && high) put(0, 1);
    put(0, 2);
    any(2);
    put(0x498342, 24);
    if (high) any(1);
    int space = rnd() % 4 ? (int)any(3) : (put(7, 3), 7);
    if (space != 7) any(low ? 4 : 1);
    else if (low) any(1);
    any(16);
    any(16);
    any((int)(rnd() % 20));
}
static void vp8(void) {
    nbits = 0;
    any(7);
    put(0, 1);
    any(16);
    put(0x9d012a, 24);
    if (rnd() % 8) any(16); else put(0, 16);
    any(16);
    any((int)(rnd() % 20));
}
static void sequence_fields(void) {
    uint32_t profile = rnd() % 8 ? (put((uint32_t)(rnd() % 3), 3), buf[0] >> 5) : any(3);
    any(1);
    int reduced = !(rnd() % 4);
    put((uint32_t)reduced, 1);
    if (reduced) any(5);
    else {
        int model = 0, delay = 0;
        if (any(1)) {
            any(32);
            any(32);
            if (any(1)) {
                int zeros = (int)(rnd() % (rnd() % 4 ? 6 : 36));   // a uvlc, the longest ones too
                for (int i = 0; i < zeros; i++) put(0, 1);
                put(1, 1);
                if (zeros < 32) any(zeros);
            }
            if ((model = (int)any(1))) {
                delay = (int)any(5) + 1;
                any(32);
                any(10);
            }
        }
        int display = (int)any(1), points = (int)(rnd() % 8 ? rnd() % 3 : rnd() % 32);
        put((uint32_t)points, 5);
        for (int i = 0; i <= points; i++) {
            any(12);
            if (any(5) > 7) any(1);
            if (model && any(1)) {
                any(delay);
                any(delay);
                any(1);
            }
            if (display && any(1)) any(4);
        }
    }
    int wb = (int)any(4) + 1, hb = (int)any(4) + 1;
    any(wb);
    any(hb);
    if (!reduced && any(1)) any(7);
    any(3);
    if (!reduced) {
        any(4);
        int order = (int)any(1);
        if (order) any(2);
        if ((any(1) || any(1)) && !any(1)) any(1);
        if (order) any(3);
    }
    any(3);
    int high = (int)any(1);
    if (profile == 2 && high) any(1);
    if (profile != 1) any(1);
    if (any(1)) {
        if (rnd() % 2) put(0x010d00, 24);   // sRGB
        else any(24);
    }
    any((int)(rnd() % 12));   // the last fields, short of their bits at times
}
static int obu(uint8_t *out, int type, const uint8_t *payload, int n) {   // with its size, of one byte more than it needs at times
    int ext = !(rnd() % 4), at = 0, size = n, extra = !(rnd() % 4);
    out[at++] = (uint8_t)(type << 3 | ext << 2 | 2 | (rnd() & 1));
    if (ext) out[at++] = (uint8_t)rnd();
    do {
        int more = size > 127 || extra;
        out[at++] = (uint8_t)((size & 0x7f) | more << 7);
        size >>= 7;
        if (!more) break;
        if (size <= 127) extra = 0;
    } while (1);
    memcpy(out + at, payload, (size_t)n);
    return at + n;
}
static void av1(void) {   // a temporal unit; its sequence header alone at times
    uint8_t unit[sizeof buf], noise[300];
    int n = 0;
    for (size_t i = 0; i < sizeof noise; i++) noise[i] = (uint8_t)rnd();
    int before = (int)(rnd() % 3);
    for (int i = 0; i < before; i++) n += obu(unit + n, i ? 5 : 2, noise, i ? (int)(rnd() % 200) : 0);
    nbits = 0;
    sequence_fields();
    n += obu(unit + n, 1, buf, bytes());
    if (rnd() % 2) n += obu(unit + n, 6, noise, (int)(rnd() % 300));
    memcpy(buf, unit, (size_t)n);
    nbits = n * 8;
}

static void page(int n) {
    uint8_t *pkt = malloc((size_t)n + !n), *a = malloc((size_t)n + 27 + 255), *b = malloc((size_t)n + 27 + 255);
    for (int i = 0; i < n; i++) pkt[i] = (uint8_t)rnd();
    memset(a, 0xaa, (size_t)n + 27 + 255);
    memset(b, 0xaa, (size_t)n + 27 + 255);
    mdec_t d = {(uint32_t)rnd(), (int64_t)rnd()};
    int first = (int)(rnd() & 1);
    size_t lb = pn_hz_movie_ogg_page(b, (size_t)n + 27 + 255, pkt, (size_t)n, d.ogg_seq, d.ogg_gran, first);
    if (n < 65025) {
        size_t la = ogg_page(&d, a, pkt, n, first);
        SAME(la == lb, "a page of %d bytes: %zu, %zu", n, la, lb);
        size_t none = pn_hz_movie_ogg_page(a, la - 1, pkt, (size_t)n, 1, 1, first);
        SAME(!none, "a page of %d bytes without room for its last: %zu", n, none);
    } else SAME(!lb, "a packet of %d bytes on one page: %zu", n, lb);
    SAME(!memcmp(a, b, (size_t)n + 27 + 255), "a page of %d bytes", n);
    free(pkt);
    free(a);
    free(b);
}

int main(void) {
    for (int run = 0; run < 3000; run++) {
        vp9();
        cuts_and_flips();
        vp8();
        cuts_and_flips();
        av1();
        cuts_and_flips();
        for (int i = 0; i < 40; i++) buf[i] = (uint8_t)rnd();
        one(buf, (int)(rnd() % 41));
    }
    for (int n = 0; n < 1100; n++) page(n);
    for (int run = 0; run < 300; run++) page((int)(rnd() % 65025));
    for (int n = 64700; n < 65400; n++) page(n);
    if (!sizes || !records || !units) { puts("a state was never reached"); failed++; }
    printf("movie streams: %s (%ld sizes, %ld sequence headers found, %ld read)\n", failed ? "FAILED" : "as the old C", sizes, units, records);
    return failed != 0;
}
