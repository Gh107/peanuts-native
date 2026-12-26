// SPDX-License-Identifier: GPL-3.0-only
// The importer's zip directory (crates/rt-host/src/nx_zip.rs) against the C it was (old_nx_zip.h): random archives, whole and damaged, and paths that are
// no file, through both, also with a read or an allocation that fails, and the same members, result, error text, errno and NxZip from each, nothing left open or
// allocated. It also fails when an outcome was not reached. Built and run by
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

// The C library's heap, for both: the fail_alloc-th request from now fails (0: none), live counts the blocks. Not under a sanitizer, which has its own
#if defined __has_feature
#if __has_feature(address_sanitizer)
#define NO_HEAP 1
#endif
#endif
#if !defined NO_HEAP && !defined __SANITIZE_ADDRESS__ && (defined __GLIBC__ || defined __APPLE__)
#define HEAP 1
#ifdef __APPLE__
#include <malloc/malloc.h>
#define LIBC_MALLOC(n) malloc_zone_malloc(malloc_default_zone(), n)
#define LIBC_REALLOC(p, n) malloc_zone_realloc(malloc_default_zone(), p, n)
#define LIBC_FREE(p) malloc_zone_free(malloc_default_zone(), p)
#else
void *__libc_malloc(size_t n);
void *__libc_realloc(void *p, size_t n);
void __libc_free(void *p);
#define LIBC_MALLOC __libc_malloc
#define LIBC_REALLOC __libc_realloc
#define LIBC_FREE __libc_free
#endif
static long fail_alloc, live;
static int no_memory(void) {
    if (!fail_alloc || --fail_alloc) return 0;
    errno = ENOMEM;
    return 1;
}
void *malloc(size_t n) {
    void *p = no_memory() ? NULL : LIBC_MALLOC(n);
    live += p != NULL;
    return p;
}
void *realloc(void *p, size_t n) {
    void *q = no_memory() ? NULL : LIBC_REALLOC(p, n);
    live += q && !p;
    return q;
}
void free(void *p) {
    live -= p != NULL;
    if (p) LIBC_FREE(p);
}
#else
#define HEAP 0
static long fail_alloc, live;
#endif

// nx_nca.c's three, which need no keys and no containers here
static char err[1024];
static long fail_read;   // the fail_read-th read from now fails (0: none)
void nx_err(const char *fmt, ...) {
    int saved = errno;
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(err, sizeof err, fmt, ap);
    va_end(ap);
    errno = saved;
}
int nx_file_size(int fd, const char *path, uint64_t *size) {
    struct stat st;
    if (fstat(fd, &st) || !S_ISREG(st.st_mode)) { nx_err("%s is not a file", path); return -1; }
    *size = (uint64_t)st.st_size;
    return 0;
}
int nx_pread_all(int fd, void *buf, size_t n, uint64_t off) {
    uint8_t *p = buf;
    if (fail_read && !--fail_read) { errno = EIO; nx_err("read failed at %llu: %s", (unsigned long long)off, strerror(errno)); return -1; }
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

static char old_err[sizeof err];
static int members, result;   // of the last both()
// Opens path with both, the bad_read-th read and the bad_alloc-th allocation failing (0: none); 1 if they differ in anything, or leave something behind
static int both(const char *path, long bad_read, long bad_alloc) {
    NxZip a, b;
    memset(&a, 0x55, sizeof a);
    memset(&b, 0xaa, sizeof b);
    long before = live;
    int fd = dup(0);
    close(fd);
    err[0] = 0, errno = 0, fail_read = bad_read, fail_alloc = bad_alloc;
    int ra = old_zip_open(&a, path), ea = errno;
    long left = fail_alloc;
    memcpy(old_err, err, sizeof err);
    long mid = live;
    err[0] = 0, errno = 0, fail_read = bad_read, fail_alloc = bad_alloc;
    int rb = nx_zip_open(&b, path), eb = errno;
    int same = ra == rb && ea == eb && left == fail_alloc && !strcmp(old_err, err) && a.n == b.n && (a.fd < 0) == (b.fd < 0) && !a.e == !b.e && live - mid == mid - before;
    fail_read = fail_alloc = 0;
    if (ra) same = same && a.fd == -1 && b.fd == -1 && !b.e && !b.n;
    for (int i = 0; same && i < a.n; i++) {
        const NxZipEntry *x = &a.e[i], *y = &b.e[i];
        same = !memcmp(x->name, y->name, sizeof x->name) && x->method == y->method && x->comp_size == y->comp_size && x->size == y->size && x->data_off == y->data_off;
    }
    if (!same) printf("DIFF: %d '%s' errno %d with %d members, was %d '%s' errno %d with %d\n", rb, err, eb, b.n, ra, old_err, ea, a.n);
    members = a.n, result = ra;
    for (int twice = 0; twice < 2; twice++) {
        old_zip_close(&a);
        nx_zip_close(&b);
        if (b.fd != -1 || b.e || b.n) printf("a closed zip is not empty\n"), same = 0;
    }
    int after = dup(0);
    close(after);
    if (after != fd || live != before) printf("left behind: descriptor %d, was %d; %ld blocks\n", after, fd, live - before), same = 0;
    return !same;
}

int main(int argc, char **argv) {
    long count[OUTCOMES] = {0}, runs = argc > 1 ? atol(argv[1]) : 12000, bad = 0, no_memory_seen = 0;
    char path[1024], no_path[3000];
    const char *tmp = getenv("TMPDIR");
    snprintf(path, sizeof path, "%s/nx_zip_XXXXXX", tmp ? tmp : "/tmp");
    int fd = mkstemp(path);
    if (fd < 0) { perror(path); return 1; }
    for (long run = 0; run < runs && bad < 10; run++) {
        archive();
        if (R(3)) damage();
        if (ftruncate(fd, 0) || pwrite(fd, f, fn, 0) != (ssize_t)fn) { perror("write"); return 1; }
        int differs = both(path, 0, 0);
        int ra = result, n = members;
        int o = !ra ? (n > 0) + (n > 64) : 3;
        for (int i = 4; ra && old_err[0] && i < OUTCOMES; i++)
            if (strstr(old_err, outcomes[i])) o = i;
        if (ra && old_err[0] && o == 3) printf("an error of no known kind: %s\n", old_err), bad++;
        count[o]++;
        // a file too short for an end record is refused before it is read here, but after it by the C that called Rust for the directory, and so now
        int long_enough = fn >= 22;
        if (long_enough && R(4) == 0) differs |= both(path, 1 + R(6), 0);
        if (HEAP && long_enough && R(4) == 0) {
            differs |= both(path, 0, 1 + R(5));
            no_memory_seen += result && !strcmp(old_err, "zip: out of memory");
        }
        if (differs) printf("in archive %ld\n", run), bad++;
    }
    if (HEAP && !no_memory_seen) printf("never reached: out of memory\n"), bad++;
    // no zip at all; the long path is cut in the text
    memset(no_path, 'x', sizeof no_path - 1);
    no_path[sizeof no_path - 1] = 0;
    const char *const paths[] = {"", "/", ".", "/dev/null", "/no such folder/a.zip", no_path};
    for (size_t i = 0; i < sizeof paths / sizeof *paths; i++) {
        bad += both(paths[i], 0, 0);
        if (!result || !strstr(old_err, i && i < 4 ? " is not a file" : "cannot open ")) printf("path %zu: '%s'\n", i, old_err), bad++;
    }
    if (ftruncate(fd, 0)) { perror("ftruncate"); return 1; }
    bad += both(path, 0, 0);   // an empty file
    close(fd);
    unlink(path);
    for (int i = 0; i < OUTCOMES; i++) {
        if (argc > 1) printf("%8ld %s\n", count[i], outcomes[i]);
        if (!count[i]) printf("never reached: %s\n", outcomes[i]), bad++;
    }
    return bad != 0;
}
