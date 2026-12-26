// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-memory/src/guest_layout.rs against the C it was ported from (old_guest_layout.h): the alias region and the block for random profiles, platforms, page sizes and
// DM_ALIAS_SIZE texts (none, sizes in every base, noise), and an old SDK's stack bounds in random images. A size with a minus sign is left out: strtoull made a huge one of it,
// which no reservation holds, and Rust refuses it. Built and run by tests/test_guest_layout_old_c.py. It also fails when a case was never reached.
#include "old_guest_layout.h"
#include "pn_memory.h"
#include <stdio.h>
#include <string.h>

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static int failed;
static long from[4], stacks, none;

static void size(const char *env) {
    static const uint64_t pages[] = {0x1000, 0x4000, 0x10000}; static const unsigned bits[] = {0, 32, 36, 39, 39, 39};
    uint64_t pg = pages[rnd() % 3], alias = (rnd() % 4 ? rnd() % 0x80000 : 0x100000 + rnd() % 64) * 0x10000, reserve = alias + (rnd() % 0x40000) * 0x10000;
    unsigned as = bits[rnd() % 6]; int ios = rnd() % 5 == 0;
    guest_alias_t a = guest_alias(reserve, alias, as, ios, env, pg); PnGuestAlias b = pn_mem_guest_alias(reserve, alias, as, ios, env, pg);
    if ((a.alias != b.alias || a.reserve != b.reserve || a.from != (int)b.from) && failed++ < 10)
        printf("DIFF alias %#llx, %u bits, DM_ALIAS_SIZE '%s': %#llx (%d), %#llx (%d)\n", (unsigned long long)alias, as, env ? env : "(null)", (unsigned long long)a.alias, a.from,
               (unsigned long long)b.alias, (int)b.from);
    from[a.from]++;
}

int main(void) {
    static const char *const texts[] = {"", " ", "0", "0x", "0x1000000000", "0X1000000000", "+0x10000000", " \t\n268435456", "02000000000", "0x10000000 bytes", "0x1000g", "08", "x",
        "18446744073709551615", "18446744073709551616", "0xffffffffffff0000", "0xffffffffffffffff0000", "99999999999999999999999999", "268435455", "0x10001000", "4 GB", "0x+1", "+ 1", "\v\f\r0x20000000"};
    for (int k = 0; k < 2000; k++) { size(NULL); for (size_t i = 0; i < sizeof texts / sizeof *texts; i++) size(texts[i]); }
    for (int i = 0; i < 1000000; i++) {
        char t[64]; uint64_t v = (rnd() << (rnd() % 24)) & (rnd() % 4 ? ~0xffffull : ~0ull);
        switch (rnd() % 4) {
        case 0: snprintf(t, sizeof t, "%#llx", (unsigned long long)v); break;
        case 1: snprintf(t, sizeof t, "%llu", (unsigned long long)v); break;
        case 2: snprintf(t, sizeof t, "%#llo", (unsigned long long)v); break;
        default: { int n = (int)(rnd() % 24); for (int j = 0; j < n; j++) t[j] = "0123456789abcdefABCDEFxX+ \tgz"[rnd() % 29]; t[n] = 0; }
        }
        size(t);
    }
    for (int i = 0; i < 1000000; i++) {
        static uint64_t image[64]; uint8_t *base = (uint8_t *)image;
        size_t data = rnd() % 256, key = rnd() % (sizeof image + 1), at = rnd() % 60; if (rnd() % 2) data = 8 * (rnd() % 8);
        memset(image, 0, sizeof image);
        if (at + 11 < 64) { image[at + 9] = 0x8000; image[at + 10] = 0x80004; image[at + 11] = 4; if (rnd() % 4 == 0) image[at + 9 + rnd() % 3] += 1 + rnd() % 2; }
        const void *r = rnd() % 50 ? base + 8 * at + (rnd() % 8 ? 0 : rnd() % 8) : rnd() % 2 ? NULL : base - 8;
        uint64_t *a = guest_legacy_stack(base, data, key, r), *b = pn_mem_legacy_stack(base, data, key, r);
        if (a != b && failed++ < 10) printf("DIFF stack bounds at %p, %p\n", (void *)a, (void *)b);
        stacks += a != NULL; none += !a;
    }
    printf("alias: %ld the profile's, %ld the Switch's, %ld DM_ALIAS_SIZE, %ld refused; %ld stack bounds, %ld without: %d differ\n", from[0], from[1], from[2], from[3], stacks, none, failed);
    return failed != 0 || !from[0] || !from[1] || !from[2] || !from[3] || !stacks || !none;
}
