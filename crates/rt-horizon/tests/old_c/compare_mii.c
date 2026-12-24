// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/mii.rs against the C it was ported from (old_mii.h): every default Mii, random ones, each value of each byte of a CharInfo, random queries and both
// stand-in files. Built and run by tests/test_mii_old_c.py.
#include "old_mii.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs; }
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static void one(int gender, int index) {   // as h_mii_Default (index) or h_mii_Random (-1) call it
    mii_charinfo a; PnMiiInfo b;
    old_entropy[0] = rnd(); old_entropy[1] = rnd(); old_entropy_at = 0;
    if (gender < 0) { mii_default(&a, index >= 3, index < 0 || index >= MII_DEFAULTS ? 0 : index); pn_hz_mii_default(index, &b); }
    else { mii_default(&a, gender, -1); pn_hz_mii_random(gender, old_entropy[0], old_entropy[1], &b); }
    SAME(!memcmp(&a, &b, sizeof b), "gender %d index %d", gender, index);
}

static void file(int parts, size_t size, size_t new_size, void (*make)(uint8_t *)) {
    uint8_t *a = mii_file(parts, size), *b = malloc(new_size);
    make(b);
    SAME(size == new_size && !memcmp(a, b, size), "the file of %d kinds", parts);
    free(a); free(b);
}

int main(void) {
    long valid = 0, found = 0;
    for (int i = -2; i < 9; i++) one(-1, i);
    for (int i = 0; i < 300; i++) one(i % 3, -1);
    for (int at = 0; at < 0x58; at++) for (int v = 0; v < 256; v++) {
        mii_charinfo c; mii_default(&c, 0, at % 6); ((uint8_t *)&c)[at] = (uint8_t)v;
        int ok = mii_ok(&c); valid += ok;
        SAME(ok == pn_hz_mii_valid((const PnMiiInfo *)&c), "byte %#x = %d", at, v);
    }
    for (int run = 0; run < 20000; run++) {
        g_mii_db_n = (int)(rnd() % 8);
        for (int i = 0; i < g_mii_db_n; i++) { for (int k = 0; k < 0x58; k++) ((uint8_t *)&g_mii_db[i])[k] = (uint8_t)rnd(); memset(g_mii_db[i].create_id, (int)(rnd() % 5), 16); }
        const PnMiiInfo *own = (const PnMiiInfo *)g_mii_db;
        int room = (int)(rnd() % 17) - 1, flags = (int)(rnd() % 6), elements = (int)(rnd() % 2), null = !(rnd() % 20);
        uint8_t a[0x5c * 16 + 1], b[sizeof a]; memset(a, 0xaa, sizeof a); memset(b, 0xaa, sizeof b);   // from an odd address
        int n = mii_get(null ? NULL : a + 1, room, flags, sizeof(mii_charinfo) + (elements ? 4 : 0)), k = pn_hz_mii_get(own, g_mii_db_n, flags, null ? NULL : b + 1, room, elements);
        SAME(n == k && !memcmp(a, b, sizeof a), "run %d: %d Miis, %d", run, n, k);
        SAME(mii_count(flags) == pn_hz_mii_count(g_mii_db_n, flags), "run %d: the count", run);
        uint8_t id[0x58]; memset(id, (int)(rnd() % 6), sizeof id);
        int i = mii_db_find(null ? NULL : id), j = pn_hz_mii_find(own, g_mii_db_n, null ? NULL : (const PnMiiInfo *)id);
        SAME(i == j, "run %d: found %d, %d", run, i, j); found += i > 0;
    }
    file(11, MII_TEX_SIZE, PN_MII_TEXTURE_FILE, pn_hz_mii_texture_file);
    file(12, MII_SHAPE_SIZE, PN_MII_SHAPE_FILE, pn_hz_mii_shape_file);
    if (!valid || !found) { puts("a state was never reached"); failed++; }
    printf("Miis: %s\n", failed ? "FAILED" : "as the old C");
    return failed != 0;
}
