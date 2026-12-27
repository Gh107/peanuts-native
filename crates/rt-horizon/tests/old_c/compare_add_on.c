// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/add_on.rs against the C it was ported from (old_add_on.h): random folders, checks and requests to both. Built and run by
// tests/test_add_on_old_c.py.
#include "old_add_on.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

// Which indices open: a rule of the round. Both sides must ask for the same ones in the same order
static unsigned shut; static uint64_t asked;
static int dm_aoc_usable(int index) { asked = asked * 1000003 + (uint64_t)index; return !shut || (unsigned)index * 2654435761u % shut != 0; }

static char names[2000][24];   // the old array's room: past it the old C lost entries, and the Rust does not
static void name_any(char *s, unsigned top) {
    static const char *const ends[] = {"", ".img", ".nup", ".nsp", ".txt", ".IMG", ".img.part", " ", "x", "."};
    static const char *const odd[] = {".", "..", "", "0", "007", "-1", "+3", " 4", "notes.txt", ".img", "2147483648", "4294967297", "99999999999999999999", "2000", "2001"};
    if (!R(12)) strcpy(s, odd[R(sizeof odd / sizeof *odd)]);
    else snprintf(s, 24, "%u%s", R(top), ends[R(8) ? R(4) : R(10)]);
}

int main(void) {
    static PnAddOns list; static char line[PN_ADD_ON_MAX * 5 + 1]; static int a[2100], b[2100]; long owned = 0, refused = 0, pages = 0;
    for (int round = 0; round < 20000; round++) {
        int entries = (int)(R(20) ? R(60) : R(2001)); unsigned top = R(3) ? 40 : 2200;
        for (int i = 0; i < entries; i++) name_any(names[i], top);
        shut = R(3) ? 0 : 2 + R(6);
        asked = 0; old_load(names, entries); uint64_t was = asked;
        memset(&list, 0, sizeof list); asked = 0;
        for (int i = 0; i < entries; i++) pn_hz_add_on_entry(&list, names[i]);
        int before = list.count;
        pn_hz_add_on_keep(&list, dm_aoc_usable);
        memset(line, 0x7f, sizeof line); pn_hz_add_on_text(&list, line, sizeof line);
        SAME(was == asked, "what is asked, round %d", round);
        SAME(g_naoc == list.count && !memcmp(g_aoc, list.index, sizeof(int) * (size_t)g_naoc), "the list, round %d: %d %d", round, g_naoc, list.count);
        SAME(!strcmp(old_line, line), "the log line, round %d", round);
        owned += list.count; refused += before - list.count;
        for (int k = 0; k < 8; k++) {
            int off = R(6) ? (int)R(70) - 5 : (int)rnd(), n = R(6) ? (int)R(50) - 3 : (int)R(2100);
            memset(a, 0x55, sizeof a); memset(b, 0x55, sizeof b);
            int x = old_list(a, off, n), y = pn_hz_add_on_list(&list, b, off, n);
            SAME(x == y && !memcmp(a, b, sizeof a), "list(%d, %d): %d %d", off, n, x, y); pages += x > 0;
        }
    }
    SAME(owned > 100000 && refused > 10000 && pages > 10000, "too few cases: %ld %ld %ld", owned, refused, pages);
    if (failed) { printf("%d differences\n", failed); return 1; }
    printf("add-on content: as the old C (%ld owned, %ld refused, %ld parts)\n", owned, refused, pages);
    return 0;
}
