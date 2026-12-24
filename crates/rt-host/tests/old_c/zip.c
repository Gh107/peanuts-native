// SPDX-License-Identifier: GPL-3.0-only
// The importer's zip directory (engine/peanuts/import/nx_zip.c over crates/rt-host/src/nx_zip.rs) against the C it was (old_nx_zip.h): random archives, whole
// and damaged, through both, and the same members, result and error text from each. It also fails when an outcome was not reached. Built and run by
// tests/test_importer_old_c.py; an argument is the number of archives.
#include "nx_zip.h"
#include "nx_internal.h"
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <unistd.h>

// nx_nca.c's two, which need no keys and no containers here
static char err[1024];
void nx_err(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(err, sizeof err, fmt, ap);
    va_end(ap);
}
int nx_pread_all(int fd, void *buf, size_t n, uint64_t off) {
    uint8_t *p = buf;
    while (n) {
        ssize_t r = pread(fd, p, n, (off_t)off);
        if (r < 0) { nx_err("read failed at %llu: %s", (unsigned long long)off, strerror(errno)); return -1; }
        if (!r) { nx_err("read beyond the end of the file at %llu", (unsigned long long)off); return -1; }
        p += r;
        n -= (size_t)r;
        off += (uint64_t)r;
    }
    return 0;
}
#include "old_nx_zip.h"

static uint64_t seed = 88172645463325252ull;
static uint64_t rnd(void) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return seed >> 7;
}
#define R(n) ((unsigned)(rnd() % (n)))

static uint8_t f[1 << 20], dir[1 << 18];
static size_t fn, dn;
static size_t marks[4096];   // where records start: damage near them is worth more than anywhere
static int nmarks;
static void put(uint8_t *b, size_t *n, uint64_t v, int bytes) {
    for (int i = 0; i < bytes; i++) b[(*n)++] = (uint8_t)(v >> 8 * i);
}
static void fill(uint8_t *b, size_t *n, size_t k) {
    while (k--) b[(*n)++] = (uint8_t)rnd();
}

static void member(void) {
    static const char *const ends[] = {".nca", ".nca", ".NCA", ".nCa", ".ncb", ".txt", "nca", ""};
    static const unsigned stems[] = {0, 1, 32, 250, 251, 252, 300};
    char name[320];
    const char *end = ends[R(8)];
    unsigned stem = R(6) ? R(40) : stems[R(7)];
    memset(name, 'a' + R(26), stem);
    if (stem && !R(20)) name[R(stem)] = 0;
    strcpy(name + stem, end);
    unsigned nlen = stem + (unsigned)strlen(end), local_extra = R(3) ? 0 : R(30), data = R(60), clen = R(4) ? 0 : R(20);
    uint64_t at = fn;
    marks[nmarks++] = fn;
    put(f, &fn, 0x04034b50, 4);
    fill(f, &fn, 22);
    put(f, &fn, nlen, 2);
    put(f, &fn, local_extra, 2);
    memcpy(f + fn, name, nlen);
    fn += nlen;
    fill(f, &fn, local_extra + data);

    uint8_t extra[128];
    size_t en = 0;
    int size64 = !R(4), comp64 = !R(4), at64 = !R(4), wide = size64 || comp64 || at64;
    if (!R(4)) {   // a field of another id first
        unsigned k = R(12);
        put(extra, &en, 2 + R(9), 2);
        put(extra, &en, k, 2);
        fill(extra, &en, k);
    }
    if (wide ? R(60) : !R(8)) {
        unsigned full = 8u * (unsigned)(size64 + comp64 + at64), k = R(30) ? full + (R(5) ? 0 : 4) : R(full + 1);
        put(extra, &en, 1, 2);
        put(extra, &en, k, 2);
        size_t from = en;
        if (size64) put(extra, &en, data, 8);
        if (comp64) put(extra, &en, data, 8);
        if (at64) put(extra, &en, R(150) ? at : ~0ull - R(40), 8);   // now and then a sum that wraps
        put(extra, &en, 0, 4);
        en = from + k;
    }
    if (!R(6)) fill(extra, &en, R(4));

    marks[nmarks++] = dn | (size_t)1 << 40;
    put(dir, &dn, 0x02014b50, 4);
    fill(dir, &dn, 6);
    put(dir, &dn, R(3) * 4, 2);
    fill(dir, &dn, 8);
    put(dir, &dn, comp64 ? 0xffffffff : data, 4);
    put(dir, &dn, size64 ? 0xffffffff : data + R(3), 4);
    put(dir, &dn, nlen, 2);
    put(dir, &dn, en, 2);
    put(dir, &dn, clen, 2);
    fill(dir, &dn, 8);
    put(dir, &dn, at64 ? 0xffffffff : at, 4);
    memcpy(dir + dn, name, nlen);
    dn += nlen;
    memcpy(dir + dn, extra, en);
    dn += en;
    fill(dir, &dn, clen);
}

static void archive(void) {
    fn = dn = 0;
    nmarks = 0;
    fill(f, &fn, R(4) ? 0 : R(40));   // a stub before the zip
    unsigned n = R(40) ? R(6) : 70 + R(150);
    for (unsigned i = 0; i < n; i++) member();
    uint64_t off = fn, size = dn;
    for (int i = 0; i < nmarks; i++)
        if (marks[i] >> 40) marks[i] = (marks[i] & 0xffffffff) + fn;
    if (!R(10)) fill(dir, &dn, R(50)), size = dn;   // less than an entry, or a bad one
    memcpy(f + fn, dir, dn);
    fn += dn;
    uint64_t count = R(30) ? n : R(4);
    if (!R(3)) {
        uint64_t rec = fn;
        marks[nmarks++] = fn;
        put(f, &fn, 0x06064b50, 4);
        fill(f, &fn, 28);
        put(f, &fn, count, 8);
        put(f, &fn, size, 8);
        put(f, &fn, off, 8);
        marks[nmarks++] = fn;
        if (R(30)) {
            put(f, &fn, 0x07064b50, 4);
            put(f, &fn, 0, 4);
            put(f, &fn, R(40) ? rec : ~0ull - R(80), 8);
            put(f, &fn, 1, 4);
        }
        switch (R(4)) {
        case 0: count = 0xffff; break;
        case 1: size = 0xffffffff; break;
        case 2: off = 0xffffffff; break;
        default: count = 0xffff, size = off = 0xffffffff;
        }
    }
    static const unsigned comments[] = {65535, 65534, 65536, 70000};
    unsigned clen = R(3) ? 0 : R(30) ? R(100) : comments[R(4)];
    marks[nmarks++] = fn;
    size_t end = fn;
    put(f, &fn, 0x06054b50, 4);
    put(f, &fn, 0, 4);
    put(f, &fn, count, 2);
    put(f, &fn, count, 2);
    put(f, &fn, size, 4);
    put(f, &fn, off, 4);
    put(f, &fn, clen, 2);
    fill(f, &fn, clen);
    if (clen > 22 && !R(3)) memcpy(f + end + 22 + R(clen - 21), f + end, R(4) ? 4 : 22);
    if (!R(200)) {   // a locator with nothing before it
        memmove(f, f + end, fn - end);
        fn -= end;
        nmarks = 0;
    }
}

static void damage(void) {
    static const uint64_t odd[] = {0, 1, 0x7fff, 0xffff, 0x7fffffff, 0xffffffff, 1ull << 32, 1ull << 63, ~0ull, ~0ull - 29, ~0ull - 30, ~0ull - 55, ~0ull - 56};
    for (unsigned k = R(3); k--;) {
        size_t at = nmarks && R(5) ? marks[R((unsigned)nmarks)] + R(60) : R((unsigned)fn + 1);
        uint64_t v = R(3) ? odd[R(13)] : R(2) ? R(200) : fn - R(100);
        int bytes = 1 << R(4);
        if (at + 8 < fn) put(f, &at, v, bytes);
    }
    if (!R(8)) fn = R(4) ? fn - R(fn < 100 ? (unsigned)fn + 1 : 100) : R((unsigned)fn + 1);
    if (!R(30)) fn = R(30) < fn ? R(30) : fn;
}

static const char *const outcomes[] = {
    "ok, no member", "ok, members", "ok, over 64 members", "no text", "read failed at", "no end-of-central", "locator missing", "zip64 end-of-central-directory locator",
    "record not where", "directory is outside", "bad central", "runs past its end", "zip64 extra field", "header offset out", "local header missing",
    "data runs past", "entries, expected",
};
enum { OUTCOMES = sizeof outcomes / sizeof *outcomes };

int main(int argc, char **argv) {
    long count[OUTCOMES] = {0}, runs = argc > 1 ? atol(argv[1]) : 12000, bad = 0;
    char path[1024], old_err[sizeof err];
    const char *tmp = getenv("TMPDIR");
    snprintf(path, sizeof path, "%s/nx_zip_XXXXXX", tmp ? tmp : "/tmp");
    int fd = mkstemp(path);
    if (fd < 0) { perror(path); return 1; }
    for (long run = 0; run < runs && bad < 10; run++) {
        archive();
        if (R(3)) damage();
        if (ftruncate(fd, 0) || pwrite(fd, f, fn, 0) != (ssize_t)fn) { perror("write"); return 1; }
        NxZip a, b;
        err[0] = 0;
        int ra = old_zip_open(&a, path);
        memcpy(old_err, err, sizeof err);
        err[0] = 0;
        int rb = nx_zip_open(&b, path);
        int same = ra == rb && !strcmp(old_err, err) && a.n == b.n && (a.fd < 0) == (b.fd < 0) && !a.e == !b.e;
        for (int i = 0; same && i < a.n; i++) {
            const NxZipEntry *x = &a.e[i], *y = &b.e[i];
            same = !memcmp(x->name, y->name, sizeof x->name) && x->method == y->method && x->comp_size == y->comp_size && x->size == y->size && x->data_off == y->data_off;
        }
        if (!same) printf("DIFF in archive %ld: %d '%s' with %d members, was %d '%s' with %d\n", run, rb, err, b.n, ra, old_err, a.n), bad++;
        int o = !ra ? (a.n > 0) + (a.n > 64) : 3;
        for (int i = 4; ra && old_err[0] && i < OUTCOMES; i++)
            if (strstr(old_err, outcomes[i])) o = i;
        if (ra && old_err[0] && o == 3) printf("an error of no known kind: %s\n", old_err), bad++;
        count[o]++;
        if (!ra) old_zip_close(&a);
        if (!rb) nx_zip_close(&b);
    }
    close(fd);
    unlink(path);
    for (int i = 0; i < OUTCOMES; i++) {
        if (argc > 1) printf("%8ld %s\n", count[i], outcomes[i]);
        if (!count[i]) printf("never reached: %s\n", outcomes[i]), bad++;
    }
    return bad != 0;
}
