// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/hipc.rs against the C it was ported from (old_hipc.h): the same messages to both, and the same request, answer and bytes from each.
// It also fails when a kind of message, a buffer of each kind or a cut output was never reached.
#include <stdio.h>
#include "old_hipc.h"
#include "pn_horizon.h"
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static long nf, kinds[6], bufs[4], handles, cut, domains;
#define CHECK(c, ...) do { if (!(c) && nf++ < 10) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
#define FEW(n) (rnd() % 3 ? 0u : (uint32_t)(rnd() % (n)))

// A message built as a client builds one, and then sometimes with words that are not
static void make(uint32_t *m, size_t words, int dom) {
    static const uint32_t types[] = {4, 4, 4, 4, 4, 6, 6, 2, 5, 0};
    for (size_t i = 0; i < words; i++) m[i] = (uint32_t)rnd();
    uint32_t nx = FEW(7), na = FEW(6), nb = FEW(6), nw = FEW(2), special = rnd() & 1;
    m[0] = types[rnd() % 10] | nx << 16 | na << 20 | nb << 24 | nw << 28;
    m[1] = (uint32_t)(rnd() % 40) | (uint32_t)(rnd() % 16) << 10 | special << 31;
    size_t at = 2;
    if (special) { uint32_t pid = rnd() & 1, nc = FEW(12), nm = FEW(3); m[at++] = pid | nc << 1 | nm << 5; at += 2 * pid + nc + nm; }
    at += 2 * nx + 3 * (na + nb + nw);
    at = (at + 3) & ~(size_t)3;
    if (dom) { m[at] = (rnd() % 8 ? 1u : 2u) | (uint32_t)(rnd() % 80) << 16; at += 4; }
    if (rnd() % 16) m[at] = 0x49434653;
    if (rnd() % 64 == 0) m[rnd() % 8] = (uint32_t)rnd();
}

int main(void) {
    static uint32_t room[0x1400 / 4], a[0x1400 / 4], b[0x1400 / 4];
    static uint8_t out[0x100];
    for (long r = 0; r < 4000000; r++) {
        size_t size = rnd() % 64 ? 0x40 + 4 * (rnd() % 0x70) : 0x1000 + 4 * (rnd() % 0x40);
        int dom = rnd() & 1;
        make(room, 0x100, dom);
        old_req x; PnHipcRequest y;
        int j = old_read(room, size, dom, &x), k = (int)pn_hz_hipc_read((const uint8_t *)room, size, dom, &y);
        CHECK(j == k, "message %ld: C %d, Rust %d", r, j, k);
        kinds[j]++;
        CHECK(x.type == y.kind && x.ndw == y.words && x.dom == y.domain, "message %ld: the header", r);
        if (j == OLD_TOO_LONG) continue;   // (the C read a domain's object past the end; nobody uses it)
        CHECK(x.obj == y.object && x.cmd == y.command && x.ver == y.version && x.magic == y.magic, "message %ld: the command", r);
        CHECK(old_seen(x.obj, x.cmd) == pn_hz_hipc_seen_bit(y.object, y.command), "message %ld: its bit", r);
        if (j != OLD_COMMAND) continue;
        CHECK(x.in == y.input && x.nin == y.input_size, "message %ld: the arguments, C %zu + %zu, Rust %zu + %zu", r, x.in, x.nin, y.input, y.input_size);
        CHECK(x.na == (int)y.na && x.nb == (int)y.nb && x.nx == (int)y.nx && x.nc == (int)y.nc && x.ncopy_in == (int)y.nhandles, "message %ld: the counts", r);
        CHECK(!memcmp(x.a, y.a, sizeof x.a) && !memcmp(x.b, y.b, sizeof x.b) && !memcmp(x.x, y.x, sizeof x.x) && !memcmp(x.c, y.c, sizeof x.c), "message %ld: the buffers", r);
        CHECK(!memcmp(x.copy_in, y.handles, sizeof x.copy_in), "message %ld: the handles", r);
        bufs[0] += x.na; bufs[1] += x.nb; bufs[2] += x.nx; bufs[3] += x.nc; handles += x.ncopy_in; domains += x.dom;

        memcpy(a, room, sizeof a); memcpy(b, room, sizeof b);
        for (size_t i = 0; i < sizeof out; i++) out[i] = (uint8_t)rnd();
        PnHipcAnswer w = {.result = (uint32_t)rnd(), .copied = FEW(0x2000), .moved = FEW(0x2000), .object = FEW(9), .value = FEW(3), .output = out, .output_size = rnd() % (sizeof out + 1)};
        if (rnd() & 1) { w.output = NULL; w.output_size = 0; }
        size_t n = old_answer(a, size, x.dom, x.ver, w.result, w.copied, w.moved, w.object, w.value, w.output, w.output_size);
        size_t o = pn_hz_hipc_answer((uint8_t *)b, size, &y, &w);
        CHECK(n == o && !memcmp(a, b, sizeof a), "answer %ld: C wrote %zu bytes of output, Rust %zu", r, n, o);
        cut += n < w.output_size;
    }
    for (int i = 0; i < 6; i++) CHECK(kinds[i], "no message of kind %d", i);
    for (int i = 0; i < 4; i++) CHECK(bufs[i], "no buffer of kind %d", i);
    CHECK(handles && cut && domains, "handles %ld, cut outputs %ld, domains %ld", handles, cut, domains);
    printf("hipc: %ld commands, %ld refused as too long, %ld outputs cut, %ld different\n", kinds[0], kinds[1], cut, nf);
    return nf != 0;
}
