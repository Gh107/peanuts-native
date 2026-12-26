// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/pack_modules.rs against the C it was ported from (old_pack_modules.h): pack.tsv files of random rows, with the modules row there, missing, twice, empty,
// too long, cut off, with CRLF ends, NULs and names no module has, and every size of the caller's buffer and list. Lines stay under the old C's 1,023 bytes: past them it took the
// rest of a line for a new one. Built and run by tests/test_pack_modules_old_c.py. It also fails when a case was never reached.
#include "old_pack_modules.h"
#include "pn_horizon.h"
#include <stdint.h>
#include <stdlib.h>
#include <unistd.h>

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static int failed;
static long files, lists, refused, full;
static char text[8192]; static size_t len;
static void put(const char *s, size_t n) { if (len + n <= sizeof text) { memcpy(text + len, s, n); len += n; } }
static void word(const char *s) { put(s, strlen(s)); }

static void one(const char *dir, size_t bufn, int max) {
    char a[600], b[600]; const char *na[32] = {0}, *nb[32] = {0};
    memset(a, 1, sizeof a); memset(b, 1, sizeof b);
    int was = pack_modules(dir, a, bufn, na, max), is = pn_hz_pack_modules(dir, b, bufn, nb, max), bad = was != is;
    for (int i = 0; !bad && i < was; i++) bad = strcmp(na[i], nb[i]) || nb[i] < b || nb[i] + strlen(nb[i]) >= b + bufn;
    for (size_t i = bufn; !bad && i < sizeof b; i++) bad = b[i] != 1;   // nothing past the caller's buffer
    if (bad && failed++ < 10) printf("DIFF buffer %zu, room for %d: %d, %d modules: %.*s\n", bufn, max, was, is, (int)len, text);
    lists += was > 0; full += was == max;
}

int main(void) {
    static const char *const names[] = {"main", "sdk", "subsdk0", "subsdk1", "subsdk9", "rtld", "a", "main.v1", "../x", "x/y", ".x", ".", "\xc3\xa9", "nnSdk\t"};
    static const char *const keys[] = {"format", "title", "build", "module", "modules ", "Modules", " modules", "modulesx", ""};
    static const char *const ends[] = {"\n", "\n", "\n", "\r\n", "\r", "\0\n", ""};
    char dir[256], path[300];
    snprintf(dir, sizeof dir, "%s/pm_XXXXXX", getenv("TMPDIR") ? getenv("TMPDIR") : "/tmp");
    if (!mkdtemp(dir)) return 2;
    snprintf(path, sizeof path, "%s/pack.tsv", dir);
    one(dir, 512, 8);   // no pack.tsv
    for (int i = 0; i < 20000; i++) {
        len = 0;
        for (int row = (int)(rnd() % 6); row >= 0; row--) {
            if (rnd() % 3) { word(keys[rnd() % 9]); if (rnd() % 4) word("\t"); }
            else word("modules\t");
            for (int k = (int)(rnd() % (rnd() % 20 ? 7 : 90)); k > 0; k--) { word(names[rnd() % (rnd() % 8 ? 8 : 14)]); for (int s = rnd() % 9 ? 1 : (int)(rnd() % 4); s > 0; s--) word(" "); }
            int e = (int)(rnd() % 7); put(ends[e], e == 5 ? 2 : strlen(ends[e]));
        }
        FILE *f = fopen(path, "wb"); if (!f || fwrite(text, 1, len, f) != len || fclose(f)) return 2;
        long before = lists; one(dir, 512, 8); one(dir, 1 + rnd() % 80, 1 + (int)(rnd() % 8)); one(dir, 512, 32);
        files++; refused += lists == before;
    }
    unlink(path); rmdir(dir);
    memset(text, 'd', sizeof text - 1); text[sizeof text - 1] = 0; len = 0; one(text, 512, 8);   // a path too long for the system
    printf("%ld files, %ld lists read (%ld with no room left), %ld files without one: %d differ\n", files, lists, full, refused, failed);
    return failed != 0 || !lists || !refused || !full;
}
