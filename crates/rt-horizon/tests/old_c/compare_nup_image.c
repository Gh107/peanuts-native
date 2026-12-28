// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/nup_image.rs against the C it was ported from (old_nup_image.h): made-up .nup files, whole ones and damaged ones, are opened by both with every kind of
// selector: the same index, or no image with the same errno and reason. Then compressed files are pinned and given back in the same order by both, with a small cache and with
// temporary files: the same bytes, errors, cache size and decompressions. Built and run by tests/test_nup_image_old_c.py. It also fails when a case was hardly ever made.
#ifndef _GNU_SOURCE
#define _GNU_SOURCE 1
#endif
#include <stdio.h>
#include "old_nup_image.h"
#include "nup_image.h"
#include "nup_fixture_zst.h"

// SHA-256 is the host's, not this port's: any hash will do, if both use the same
void plat_sha256(const void *p, size_t n, uint8_t out[32]) {
    uint64_t h[4] = {n + 1, 2, 3, 4}; const uint8_t *b = p;
    for (size_t i = 0; i < n; i++) h[i & 3] = (h[i & 3] ^ b[i]) * 1099511628211ull + (h[(i + 1) & 3] >> 7);
    memcpy(out, h, 32);
}

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

enum { DIRS = 40, FILES = 60, KIDS = DIRS + FILES, PACKS = 6 };
static uint8_t file[1 << 25]; static size_t len, toc_size, o_dir, o_file, o_kids, o_pool; static uint32_t nd, nf, nk, npk;
static const size_t TOC = 0x80;
static void w32(size_t at, uint32_t v) { memcpy(file + at, &v, 4); }
static void w64(size_t at, uint64_t v) { memcpy(file + at, &v, 8); }
static uint64_t r64(size_t at) { uint64_t v; memcpy(&v, file + at, 8); return v; }

static uint32_t huge;   // the size of the next container's first compressed file, in more than one piece of the 8 MiB read and written at a time
// A zstd frame by hand: stored and run-length blocks. kind 0: its size is in the header; 1: it is not; 2: the size is one byte too large
static size_t frame(uint8_t *o, uint64_t size, int kind) {
    size_t n = 0; uint32_t magic = 0xFD2FB528; memcpy(o, &magic, 4); n = 4;
    if (kind == 1) { o[n++] = 0; o[n++] = 0x38; }   // a window of 128 KiB
    else { uint32_t s = (uint32_t)size + (kind == 2); o[n++] = 0xA0; memcpy(o + n, &s, 4); n += 4; }
    do {
        uint32_t run = huge ? !R(4) || size < 200000 : R(3) != 0, most = run || huge ? 100000 : 1024, b; if (most > size) most = (uint32_t)size;
        b = R(4) ? most : R(most + 1);
        uint32_t h = (b == size) | run << 1 | b << 3; memcpy(o + n, &h, 3); n += 3;
        if (run) o[n++] = (uint8_t)rnd(); else for (uint32_t i = 0; i < b; i++) o[n++] = (uint8_t)rnd();
        if (b == size) return n;
        size -= b;
    } while (1);
}

static void seal(void) { plat_sha256(file + TOC, toc_size, file + 0x18); }
static struct { uint64_t tid; uint32_t ver; uint8_t kind; } packs[PACKS];
static void container(void) {
    static const char *const sep[] = {"", ".", "..", "\xff", "A", "~~", "0"};
    memset(file, 0, 1 << 16);
    struct { uint32_t first, count, name, len; } d[DIRS]; uint32_t kids[KIDS], fname[FILES], flen[FILES]; char pool[KIDS * 8]; size_t pl = 0;
    npk = 1 + R(PACKS); nd = nk = nf = 0;
    uint32_t root[PACKS]; for (uint32_t i = 0; i < npk; i++) root[i] = R(12) ? nd++ : NUP_NONE;
    if (!nd) root[0] = nd++;
    uint32_t want_f = R(FILES), want_d = nd + R(DIRS - nd + 1);
    memset(d, 0, sizeof d);
    for (uint32_t i = 0; i < nd; i++) {
        d[i].first = nk; uint32_t c = R(9);
        for (uint32_t j = 0; j < c; j++) {
            int dir = !R(3); if (dir ? nd >= want_d : nf >= want_f) continue;
            uint32_t at = (uint32_t)pl, l = (uint32_t)snprintf(pool + pl, 8, "a%02x%s", j, sep[R(7)]); pl += l;
            if (dir) { d[nd].name = at; d[nd].len = l; kids[nk++] = nd++; } else { fname[nf] = at; flen[nf] = l; kids[nk++] = 1000 + nf++; }
        }
        d[i].count = nk - d[i].first;
    }
    o_dir = 0x30 + 0x40 * npk; o_file = o_dir + 0x18 * nd; o_kids = o_file + 0x50 * nf; o_pool = o_kids + 4 * nk; toc_size = o_pool + pl;
    size_t blob = (TOC + toc_size + 15 + 16 * R(3)) & ~(size_t)15, at = blob;
    memcpy(file + TOC, "TOC\x01", 4); w32(TOC + 4, npk); w64(TOC + 8, nd); w64(TOC + 0x10, nf); w64(TOC + 0x18, o_pool); w64(TOC + 0x20, pl);
    // The packages' metadata: control records come first, or an empty one before them
    for (uint32_t i = 0; i < npk; i++) {
        size_t p = TOC + 0x30 + 0x40 * i; uint8_t kind = (uint8_t)(!i && R(2) ? 0 : R(8) ? R(3) : 3 + R(2));
        packs[i].kind = kind; packs[i].ver = R(4) << 16; packs[i].tid = 0x0100000000010000ull + (R(3) ? 0 : R(4)) + (kind == 2 ? 0x1000 + R(4) : 0);
        w64(p, packs[i].tid); w32(p + 8, NUP_NONE); w32(p + 0xC, NUP_NONE); w32(p + 0x10, root[i]); w32(p + 0x14, packs[i].ver); file[p + 0x18] = kind;
    }
    for (uint32_t i = 0; i < nd; i++) { size_t p = TOC + o_dir + 0x18 * i; w32(p, d[i].name); w32(p + 4, d[i].len); w32(p + 8, d[i].first); w32(p + 12, d[i].count); }
    for (uint32_t i = 0; i < nk; i++) w32(TOC + o_kids + 4 * i, kids[i] >= 1000 ? kids[i] - 1000 + nd : kids[i]);
    memcpy(file + TOC + o_pool, pool, pl);
    for (uint32_t i = 0; i < npk; i++) {
        size_t p = TOC + 0x30 + 0x40 * i, from = at; if (!R(4)) continue;
        for (unsigned t = R(2), n = 1 + R(4); n--; t++) { uint32_t l = R(40), h = t; memcpy(file + at, &h, 4); memcpy(file + at + 4, &l, 4); at += 8; while (l--) file[at++] = (uint8_t)rnd(); }
        w64(p + 0x20, from); w32(p + 0x28, (uint32_t)(at - from) - (R(8) ? 0 : R(12))); at = (at + 15) & ~(size_t)15;
    }
    for (uint32_t i = 0; i < nf; i++) {
        size_t p = TOC + o_file + 0x50 * i, stored; uint64_t size; uint8_t zstd = R(3) != 0;
        w32(p, fname[i]); w32(p + 4, flen[i]);
        if (!zstd) { size = stored = R(4) ? R(3000) : 0; for (size_t j = 0; j < stored; j++) file[at + j] = (uint8_t)rnd(); }
        else if (!R(6)) { size = 102000; stored = sizeof nup_zst; memcpy(file + at, nup_zst, stored); }
        else {
            size = R(5) ? R(60000) : R(400000); if (huge) size = huge;
            int kind = R(12) || huge ? (int)R(2) : 2; stored = frame(file + at, size, kind); huge = 0;
            if (!R(10)) size += R(3) - 1u;                                        // the table says another size
            if (!R(10)) stored -= 1 + R(stored > 9 ? 8 : 1);                      // cut short
            if (!R(12)) file[at + R((unsigned)stored)] ^= (uint8_t)(1 + R(255));   // damaged
            if (size > 1u << 30) size = 0;
        }
        w64(p + 8, size); w64(p + 0x10, at); w64(p + 0x18, stored); file[p + 0x40] = zstd; at = (at + stored + 15) & ~(size_t)15;
    }
    len = at; memcpy(file, "NUP\x01\x80", 5); file[6] = 1; w64(8, TOC); w64(0x10, toc_size); w64(0x38, blob); w64(0x40, len); w32(0x48, npk); seal();
}
static uint64_t odd(uint64_t v) {   // a number near the right one, near a limit or far away
    const uint64_t at[] = {0, 1, nd, nd + nf, nk, toc_size, o_pool, len, UINT32_MAX, 1ull << 31, 1ull << 63, UINT64_MAX};
    return R(3) ? v + R(33) - 16 : at[R(12)] + R(3) - 1;
}
static void damage(int kind) {
    size_t dir = TOC + o_dir + 0x18 * R(nd), f = TOC + o_file + 0x50 * R(nf ? nf : 1), p = TOC + 0x30 + 0x40 * R(npk);
    int sealed = 1;
    if (kind == 18) { w32(0x48, 0); w32(TOC + 4, 0); }
    if (kind == 19 && nf) { file[f + 0x40] = 1; w64(f + 0x18, 0); }
    if (kind == 20) { w64(p + 0x20, TOC + 8 + 8 * R(2)); w32(p + 0x28, 8); }   // a folder or file count that reads as a record
    switch (kind) {
    case 1: { static const uint8_t at[] = {8, 0x10, 0x38, 0x40}; size_t a = at[R(4)]; w64(a, odd(r64(a))); break; }
    case 2: { static const uint8_t at[] = {0, 1, 2, 3, 4, 5, 0x18, 0x37, 0x48, 0x4C}; file[at[R(10)]] ^= (uint8_t)(1 + R(255)); sealed = 0; break; }
    case 3: { size_t a = TOC + 8 + 8 * R(4); w64(a, odd(r64(a))); break; }
    case 4: file[TOC + R(8)] ^= (uint8_t)(1 + R(255)); break;
    case 5: w32(dir + 4 * R(4), (uint32_t)odd(R(20))); break;
    case 6: if (nk) w32(TOC + o_kids + 4 * R(nk), (uint32_t)odd(R(nd + nf))); break;
    case 7: if (nf) w32(f + 4 * R(2), (uint32_t)odd(R(20))); break;
    case 8: if (nf) { size_t a = f + 8 + 8 * R(3); w64(a, odd(r64(a))); } break;
    case 9: if (nf) file[f + 0x40] = (uint8_t)R(4); break;
    case 10: if (toc_size > o_pool) file[TOC + o_pool + R((unsigned)(toc_size - o_pool))] = "\0/.ab"[R(5)]; break;
    case 11: file[p + 0x18] = (uint8_t)R(7); break;
    case 12: w32(p + 0x10, (uint32_t)odd(nd)); break;
    case 13: if (R(2)) w64(p + 0x20, odd(r64(p + 0x20))); else w32(p + 0x28, (uint32_t)odd(0)); break;
    case 14: len = R((unsigned)len + 1); sealed = 0; break;
    case 15: len += 1 + R(40); sealed = 0; break;
    case 16: file[TOC + R((unsigned)toc_size)] ^= (uint8_t)(1 + R(255)); sealed = R(4) != 0; break;
    case 17: if (nf) { memcpy(file + f + 0x18, file + f + 8, 8); file[f + 0x40] = 0; w64(f + 0x10, r64(f + 0x10) + R(9)); } break;   // raw, perhaps not at a multiple of 16
    }
    if (sealed) seal();
}

static char path[1000];
static void put(void) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600); if (fd < 0 || write(fd, file, len) != (ssize_t)len || close(fd)) { perror(path); exit(2); }
}
static int next_fd(void) { int fd = open("/dev/null", O_RDONLY); close(fd); return fd; }
static void selector(char *s, size_t n) {
    static const char *const odd_ones[] = {"bas", "base/x", "update/", "update/1x", "addon/01", "addon/010000000001100g", "aoc/", "aoc/x", "program/1", "program/0/base", "program/16/base",
        "program//base", "program/x/base", "program/1/aoc/1", "program/1/", "update/4294967295", "romfs", "/base", "program/15/update/0"};
    unsigned i = R(npk); char s1[100] = "", s2[100];
    switch (R(10)) {
    case 0: case 1: break;
    case 2: case 3: snprintf(s1, sizeof s1, "base"); break;
    case 4: case 5: snprintf(s1, sizeof s1, "update/%u", packs[i].ver); break;
    case 6: snprintf(s1, sizeof s1, R(2) ? "addon/%016llx" : "addon/%016llX", (unsigned long long)packs[i].tid); break;
    case 7: snprintf(s1, sizeof s1, "aoc/%u", (unsigned)(packs[i].tid & 0xFFF) + !R(4)); break;
    case 8: if (R(2)) snprintf(s1, sizeof s1, "program/%u/base", 1 + R(4)); else snprintf(s1, sizeof s1, "program/%u/update/%u", 1 + R(4), packs[i].ver); break;
    case 9: snprintf(s1, sizeof s1, "%s", odd_ones[R(sizeof odd_ones / sizeof *odd_ones)]); break;
    }
    static const char *const end[] = {"", "", "/romfs", "/", "/romfs/", "//"};
    snprintf(s2, sizeof s2, "%s", s1); snprintf(s, n, "%s%s%s", *s1 || R(2) ? ":" : "", s2, *s1 ? end[R(6)] : "");
    if (*s1 == 0 && s[0] == ':' && R(2)) snprintf(s, n, ":/romfs");
}

static unsigned opened, refused, got, bad, evicted, mapped, records, big;
static void compare(void) {
    char spec[1200], sel[200], w1[300], w2[300]; selector(sel, sizeof sel);
    int by_fd = R(5) ? -1 : open(path, O_RDONLY); const char *leaf = strrchr(path, '/') + 1;
    if (by_fd >= 0) snprintf(spec, sizeof spec, "fd:%d/%s%s", by_fd, leaf, sel); else snprintf(spec, sizeof spec, "%s%s", path, sel);
    if (by_fd >= 0 && !R(20)) { close(by_fd); by_fd = -1; }
    int before = next_fd();
    const char *ver = strstr(sel, ":update/"); int number = !ver || (ver[8] >= '0' && ver[8] <= '9');   // the old C took "update/" without a number for version 0 here only
    for (unsigned t = 1; number && t < 5; t++) {
        uint8_t o1[64] = {0}, o2[64] = {0}; size_t cap = R(65); int64_t a = old_nup_meta_record(spec, t, o1, cap), b = nup_meta_record(spec, t, o2, cap);
        SAME(a == b && !memcmp(o1, o2, sizeof o1), "record %u of %s: %lld, %lld", t, spec, (long long)a, (long long)b); records += a >= 0;
    }
    static const char *const cache[] = {"", "0", "1"}, *const disk[] = {"", "0", "0.05", "0.05"};
    setenv("DM_NUP_CACHE_MB", cache[R(3)], 1); const char *dm = len > 4 << 20 ? "1" : disk[R(4)]; setenv("DM_NUP_DISK_MB", dm, 1);
    char tmp[1000]; snprintf(tmp, sizeof tmp, "%.*s%s", (int)(leaf - path - 1), path, R(6) ? "" : "/none"); setenv("TMPDIR", tmp, 1);
    memset(w1, 0, sizeof w1); memset(w2, 0, sizeof w2); size_t wn = R(9) ? sizeof w1 : R(30);
    errno = 0; old_romfs_img *a = old_nup_image_open(spec, w1, wn); int ea = errno;
    errno = 0; romfs_img *b = nup_image_open(spec, w2, wn); int eb = errno;
    SAME(!a == !b && (a || (ea == eb && !strcmp(w1, w2))), "%s: %s (errno %d), %s (errno %d)", spec, a ? "opened" : w1, ea, b ? "opened" : w2, eb);
    if (a && b) {
        opened++; old_nup_aux *x = a->aux; nup_aux *y = b->aux;
        SAME(a->n == b->n && a->damaged == b->damaged && x->nz == y->nz && x->budget == y->budget && !strcmp(x->what, y->what), "%s: %s, %s", spec, x->what, y->what);
        size_t names = 0; for (uint64_t i = 0; i < a->n; i++) names += a->e[i].nlen;
        SAME(a->n == b->n && !memcmp(a->e, b->e, a->n * 24 + names) && b->names == (const char *)(b->e + b->n), "%s: another index", spec);
        if (R(2)) x->budget = y->budget = R(300000);
        struct { uint64_t i; const uint8_t *p; } pin[8]; int pins = 0;
        for (int k = x->nz ? 24 : 0; k--;) {
            if (pins == 8 || (pins && R(5) < 2)) { int j = (int)R((unsigned)pins); uint64_t was = x->held; old_nup_z_put(a, pin[j].i); nup_z_put(b, pin[j].i); pin[j] = pin[--pins]; evicted += x->held < was; }
            else {
                uint64_t i = R((unsigned)(x->nz < 5 ? x->nz : 5)); *w1 = *w2 = 0;
                errno = 0; const uint8_t *p = old_nup_z_get(a, i, w1, wn); ea = errno; errno = 0; const uint8_t *q = nup_z_get(b, i, w2, wn); eb = errno;
                SAME(!p == !q && (p || (ea == eb && !strcmp(w1, w2))), "file %llu of %s: %s (errno %d), %s (errno %d)", (unsigned long long)i, spec, p ? "read" : w1, ea, q ? "read" : w2, eb);
                mapped += p && x->z[i].mapped; big += p && x->z[i].mapped && x->z[i].size > 8 << 20;
                if (p && q) { got++; SAME(!memcmp(p, q, x->z[i].size), "file %llu of %s: other bytes", (unsigned long long)i, spec); pin[pins].i = i; pin[pins++].p = q; }
                else { bad++; if (p) old_nup_z_put(a, i); if (q) nup_z_put(b, i); }
            }
            SAME(x->held == y->held && x->ndec == y->ndec, "%s: %llu bytes after %llu decompressions, %llu after %llu", spec, (unsigned long long)x->held, (unsigned long long)x->ndec,
                 (unsigned long long)y->held, (unsigned long long)y->ndec);
            for (int j = 0; j < pins; j++) SAME(!memcmp(pin[j].p, x->z[pin[j].i].buf, x->z[pin[j].i].size), "a pinned file of %s changed", spec);
        }
    } else refused++;
    old_romfs_image_close(a); romfs_image_close(b);
    SAME(next_fd() == before, "%s: a descriptor was left open", spec);
    if (by_fd >= 0) close(by_fd);
}

static void specs(void) {
    static const char *const part[] = {".nup", ".nsp", ":", "/", "romfs", "/romfs", "base", "a", ".", "fd:", "7", "2147483648", "update/1"};
    for (int k = 0; k < 200000; k++) {
        char s[200] = "", f1[64], f2[64], s1[64], s2[64]; for (unsigned n = R(9); n--;) strcat(s, part[R(13)]);
        size_t fn = 1 + R(64), sn = 1 + R(20); memset(f1, 9, 64); memset(f2, 9, 64); memset(s1, 9, 64); memset(s2, 9, 64);
        int a = old_nup_split(s, f1, fn, s1, sn), b = nup_split(s, f2, fn, s2, sn);
        SAME(a == b && (!a || (!strcmp(f1, f2) && !strcmp(s1, s2))), "split \"%s\" in %zu and %zu: %d, %d", s, fn, sn, a, b);
        SAME(old_nup_is_spec(s) == nup_is_spec(s), "is_spec \"%s\"", s);
        int x = -5, y = -5; errno = 0; a = old_nup_fd_spec(s, &x); int e = errno; errno = 0; b = nup_fd_spec(s, &y);
        SAME(a == b && x == y && (a >= 0 || e == errno), "fd_spec \"%s\": %d, %d", s, a, b);
    }
    SAME(!nup_is_spec(NULL), "no spec");
}

// Threads share decompressions while the cache has room for none of the files: every pinned file keeps its bytes
static romfs_img *shared; static uint8_t *right[16]; static uint64_t sizes[16]; static unsigned wrong;
static void *reader(void *arg) {
    uint64_t s = (uintptr_t)arg * 7919 + 1; nup_aux *a = shared->aux; char why[200];
    for (int k = 0; k < 1500; k++) {
        s = s * 6364136223846793005ull + 1442695040888963407ull; uint64_t i = (s >> 33) % a->nz;
        const uint8_t *p = nup_z_get(shared, i, why, sizeof why);
        if (!p || memcmp(p, right[i], sizes[i])) __atomic_add_fetch(&wrong, 1, __ATOMIC_RELAXED);
        if (p) nup_z_put(shared, i);
    }
    return NULL;
}
static void threads(const char *disk) {
    char why[200]; setenv("DM_NUP_CACHE_MB", "0", 1); setenv("DM_NUP_DISK_MB", "0", 1);
    old_romfs_img *o = NULL;
    for (;;) {   // a file with some compressed files, all of them whole
        container(); put(); old_romfs_image_close(o); if (!(o = old_nup_image_open(path, why, sizeof why))) continue;
        old_nup_aux *a = o->aux; if (a->nz < 3 || a->nz > 16) continue;
        uint64_t i = 0;
        for (; i < a->nz; i++) { const uint8_t *p = old_nup_z_get(o, i, why, sizeof why); if (!p) break; free(right[i]); right[i] = malloc(a->z[i].size + 1); memcpy(right[i], p, sizes[i] = a->z[i].size); old_nup_z_put(o, i); }
        if (i == a->nz) break;
    }
    old_romfs_image_close(o); setenv("DM_NUP_DISK_MB", disk, 1); shared = nup_image_open(path, why, sizeof why); if (!shared) { SAME(0, "threads: %s", why); return; }
    pthread_t t[6]; for (uintptr_t i = 0; i < 6; i++) pthread_create(&t[i], NULL, reader, (void *)i);
    for (int i = 0; i < 6; i++) pthread_join(t[i], NULL);
    SAME(!wrong && !((nup_aux *)shared->aux)->held, "threads: %u wrong reads, %llu bytes left in a cache of 0", wrong, (unsigned long long)((nup_aux *)shared->aux)->held);
    romfs_image_close(shared);
}

static void without_zstd(void) {   // the file threads() left: it opens, its compressed files do not (the old C decided that when it was compiled)
    char why[200] = ""; const nup_platform p = {.sha256 = plat_sha256, .budget = 1 << 20}; romfs_img *m = nup_image_open_host(path, &p, why, sizeof why);
    if (!m) { SAME(0, "without zstd: %s", why); return; }
    errno = 0; const uint8_t *z = nup_z_get(m, 0, why, sizeof why);
    SAME(!z && errno == ENOTSUP && !strcmp(why, "this host is built without a zstd decompressor (DM_NUP_ZSTD)"), "without zstd: %s (errno %d)", why, errno);
    romfs_image_close(m);
}

int main(int argc, char **argv) {
    int rounds = argc > 2 ? atoi(argv[2]) : 12000; snprintf(path, sizeof path, "%s/a.nup", argv[1]);
    specs();
    for (int k = 0; k < rounds; k++) { container(); if (k % 3) damage(1 + R(20)); put(); compare(); }
    for (int k = 0; k < 200 && big < 40; k++) { do { huge = k % 2 ? 24 << 20 : (8 << 20) + 1 + R(2000); container(); } while (huge); put(); compare(); }
    threads("0"); threads("0.02"); without_zstd();
    for (int i = 0; i < 16; i++) free(right[i]);
    printf("%u opened, %u refused, %u files read, %u bad, %u evictions, %u mapped, %u records, %d differences\n", opened, refused, got, bad, evicted, mapped, records, failed);
    unsigned few = (unsigned)rounds / 20;
    if (opened < few || refused < few || got < few || bad < few || evicted < few || mapped < few || big < 40 || records < few) { puts("too few of a kind"); return 1; }
    return failed != 0;
}
