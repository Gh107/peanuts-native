// SPDX-License-Identifier: GPL-3.0-only
// The importer's NCZ reader (crates/rt-host/src/nx_ncz.rs) against the C it was (old_nx_ncz.h), through the functions nx_internal.h declares: the same
// answers, error texts, bytes, hashes and progress, and nothing left open, allocated or on disk. First tables at every limit, then random ones, whole and
// damaged, then files with a real body, solid and in blocks: read in pieces, unpacked and checked on one thread or several, cut, damaged and stopped, and with
// reads, writes and allocations that fail. Fails too when a state it is there for was never reached. tests/test_nx_ncz_old_c.py builds and runs it; an
// argument is the number of rounds in percent.
#include <errno.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

// The C library's heap, for both: the fail_alloc-th request from now fails (0: none), live counts the blocks. Not under a sanitizer, which has its own
#if defined __has_feature
#if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer)
#define NO_HEAP 1
#endif
#endif
static _Atomic long fail_alloc, live;
#if !defined NO_HEAP && !defined __SANITIZE_ADDRESS__ && !defined __SANITIZE_THREAD__ && (defined __GLIBC__ || defined __APPLE__)
#define HEAP 1
#ifdef __APPLE__
#include <malloc/malloc.h>
#define LIBC_CALLOC(n, k) malloc_zone_calloc(malloc_default_zone(), n, k)
#define LIBC_REALLOC(p, n) malloc_zone_realloc(malloc_default_zone(), p, n)
#define LIBC_MALLOC(n) malloc_zone_malloc(malloc_default_zone(), n)
#define LIBC_FREE(p) malloc_zone_free(malloc_default_zone(), p)
#else
void *__libc_malloc(size_t n);
void *__libc_calloc(size_t n, size_t k);
void *__libc_realloc(void *p, size_t n);
void __libc_free(void *p);
#define LIBC_MALLOC __libc_malloc
#define LIBC_CALLOC __libc_calloc
#define LIBC_REALLOC __libc_realloc
#define LIBC_FREE __libc_free
#endif
static int no_memory(void) {
    if (!fail_alloc || atomic_fetch_sub(&fail_alloc, 1) != 1) return 0;
    errno = ENOMEM;
    return 1;
}
void *malloc(size_t n) { void *p = no_memory() ? NULL : LIBC_MALLOC(n); live += p != NULL; return p; }
void *calloc(size_t n, size_t k) { void *p = no_memory() ? NULL : LIBC_CALLOC(n, k); live += p != NULL; return p; }
void *realloc(void *p, size_t n) { void *q = no_memory() ? NULL : LIBC_REALLOC(p, n); live += q && !p; return q; }
void free(void *p) { live -= p != NULL; if (p) LIBC_FREE(p); }
#else
#define HEAP 0
#endif

// The file both read is in memory, the NCZ AT bytes into it; what lies past the bytes given (a block of a file of tables only) is made up from its offset
enum { AT = 3, MEM = 1 << 20 };
static const uint8_t *file; static uint64_t file_size, file_given;
#define fstat(fd, s) ((s)->st_size = (off_t)(AT + file_size), 0)
#include "old_nx_ncz.h"
#undef fstat
void nx_ncz_test_unlinked_refuses(int on);

static _Thread_local char msg[512];   // nx_nca.c's nx_errbuf
void nx_err(const char *fmt, ...) { int e = errno; va_list a; va_start(a, fmt); vsnprintf(msg, sizeof msg, fmt, a); va_end(a); errno = e; }
const char *nximport_last_error(void) { return msg; }
_Atomic int nx_stop;
static int threads = 1;
int nx_threads(void) { return threads; }
int nx_file_size(int fd, const char *path, uint64_t *size) { (void)fd; (void)path; *size = AT + file_size; return 0; }

static _Atomic long fail_read, fail_write;   // the n-th from now fails (0: none)
static int fails_now(_Atomic long *n) { return *n && atomic_fetch_sub(n, 1) == 1; }
int nx_pread_all(int fd, void *buf, size_t n, uint64_t off) {
    uint8_t *b = buf;
    if (fails_now(&fail_read)) { errno = EIO; nx_err("a read failed"); return -1; }
    if (fd != MEM) {
        while (n) { ssize_t k = pread(fd, b, n, (off_t)off); if (k <= 0) { nx_err("read beyond the end of the body file"); return -1; } b += k; n -= (size_t)k; off += (uint64_t)k; }
        return 0;
    }
    if (off < AT || off - AT > file_size || n > file_size - (off - AT)) { nx_err("a read outside the NCZ"); return -1; }
    off -= AT;
    size_t k = off >= file_given ? 0 : file_given - off < n ? (size_t)(file_given - off) : n;
    if (k) memcpy(b, file + off, k);
    for (; k < n; k++) b[k] = (uint8_t)((off + k) * 0x9E3779B1u >> 24);
    return 0;
}
// the C library's, for both: one that fails, and now and then one that is interrupted
static unsigned writes;
ssize_t pwrite(int fd, const void *p, size_t n, off_t off) {
    if (fails_now(&fail_write)) { errno = ENOSPC; return -1; }
    if (++writes % 5 == 0) { errno = EINTR; return -1; }
    return lseek(fd, off, SEEK_SET) == off ? write(fd, p, n > 100000 ? n / 2 : n) : -1;
}
int nx_pwrite_all(int fd, const void *p, size_t n, uint64_t off) {
    const uint8_t *b = p;
    while (n) { ssize_t w = pwrite(fd, b, n, (off_t)off); if (w < 0) { if (errno == EINTR) continue; nx_err("write failed"); return -1; } b += w; n -= (size_t)w; off += (uint64_t)w; }
    return 0;
}

// ---- what was reached: a refusal by its words, then the rest
enum { OK, SMALL, NEWER, NO_MAGIC, COUNT, XTS, TYPE, GAP, NO_BODY, LAYOUT, BSIZE, MISMATCH, TABLE_CUT, NO_DATA, BLOCK, CUT, WRAPS, OUTSIDE, REFUSALS };
enum { SOLID = REFUSALS, BLOCKS, NEAR_2_64, READ, READ_DAMAGED, PLAIN, PLAIN_FAILS, NOT_PLAIN, PAST_END, NOT_UNPACKED, UNPACKED, HASHED, CHECKED, TWICE, WINDOW, DAMAGED, ENDS,
       ENDS_EARLY, DAMAGED_END, MORE, BAD_BLOCK, STOPPED, READ_FAILS, WRITE_FAILS, NO_FOLDER, NO_FILE, NO_MEMORY, STATES };
static const struct { const char *name, *text; } state[STATES] = {
    { "accepted", NULL }, { "small", "is too small" }, { "newer", "NCZSECT2" }, { "no magic", "no NCZSECTN" }, { "count", " ranges): the file" }, { "XTS", "AES-XTS" },
    { "type", "unknown encryption type" }, { "gap", "a gap or an overlap" }, { "no body", "has no compressed bytes" }, { "layout", "uses block layout" },
    { "block size", " blocks, more than" }, { "mismatch", "does not match its range table" }, { "table cut", "its block table is cut off" }, { "no data", "no compressed data after" },
    { "block", " claims " }, { "cut", "its blocks need" }, { "wraps", "has a bad range table: the" }, { "outside", "lies outside the file" },
    { "solid", NULL }, { "blocks", NULL }, { "NCA near 2^64", NULL }, { "read", NULL }, { "a damaged block read", NULL }, { "held plain", NULL }, { "held plain, not readable", NULL },
    { "not held plain", NULL }, { "past the end", "read past the end" }, { "not unpacked", "before it was unpacked" }, { "unpacked", NULL }, { "hashed", NULL }, { "checked", NULL },
    { "twice", "is unpacked already" }, { "window", "window larger than" }, { "damaged stream", " bytes): the file is damaged" }, { "stream ends", " ends after " },
    { "stream ends early", "compressed data ends early" }, { "damaged end", "does not decompress at its end" }, { "more data", "holds more data" }, { "damaged block", NULL },
    { "stopped", "was stopped" }, { "read fails", "a read failed" }, { "write fails", "cannot write into" }, { "no folder", "cannot make the folder" }, { "no file", "cannot unpack" },
    { "no memory", "out of memory" } };
static long seen[STATES];
static int which(const char *m) { for (int i = 0; i < STATES; i++) if (state[i].text && strstr(m, state[i].text)) return i; return -1; }

static uint64_t rng = 0x9E3779B97F4A7C15ull;
static uint64_t rnd(void) { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; return rng * 0x2545F4914F6CDD1Dull; }
static uint64_t below(uint64_t n) { return rnd() % n; }
static const char *what = "random"; static uint64_t round_no;
static char old_msg[512], new_msg[512];
#define SAME(c) do { if (!(c)) { printf("line %d: %s, %s %llu\n  old: %s\n  new: %s\n", __LINE__, #c, what, (unsigned long long)round_no, old_msg, new_msg); exit(1); } } while (0)
// each call's answer, with the text it set, which must be the same
static int old_rc(int rc) { memcpy(old_msg, msg, sizeof msg); return rc; }
static int new_rc(int rc) {
    memcpy(new_msg, msg, sizeof msg);
    char *own = strstr(new_msg, "/new"); if (own) memcpy(own, "/old", 4);   // each unpacks into its own folder
    SAME(!strcmp(old_msg, new_msg)); return rc;
}
#define OLD(call) old_rc((msg[0] = 0, errno = 0, (call)))
#define NEW(call) new_rc((msg[0] = 0, errno = 0, (call)))

// ---- both
typedef struct Both { OldNcz *o; NxNcz *n; } Both;
static NxContainer con = { .fd = MEM, .path = "dir\\sub/x.nsz" }; static NxEntry ent = { .name = "abc.ncz", .off = AT };
static int open_both(Both *b) {   // the number of the refusal
    long at[2] = { fail_alloc, fail_read };
    b->o = (OldNcz *)&con; b->n = (NxNcz *)&con; ent.size = file_size;
    int rc = OLD(old_ncz_open(&b->o, &con, &ent));
    fail_alloc = at[0]; fail_read = at[1];
    SAME(rc == NEW(nx_ncz_open(&b->n, &con, &ent)));
    fail_alloc = fail_read = 0;
    SAME(rc ? !b->o && !b->n && old_msg[0] : b->o && b->n && !old_msg[0]);
    int why = rc ? which(old_msg) : OK;
    SAME(why >= 0); seen[why]++;
    return why;
}
static void close_both(Both *b) { old_ncz_close(b->o); nx_ncz_close(b->n); b->o = NULL; b->n = NULL; }
static uint8_t *pa, *pb; static size_t room;   // a piece from each, grown as needed

static void same_piece(Both *b, uint64_t off, size_t len, const uint8_t key[16], const uint8_t ctr[16]) {
    NxStore *o = old_ncz_store(b->o), *n = nx_ncz_store(b->n);
    if (room < len + 1) { free(pa); free(pb); room = len + 1; pa = malloc(room); pb = malloc(room); if (!pa || !pb) abort(); }
    SAME(o->unit_end(o, off) == n->unit_end(n, off));
    memset(pa, 0x5A, len + 1); memset(pb, 0x5A, len + 1);
    int rc = OLD(o->raw(o, off, pa, len));
    SAME(rc == NEW(n->raw(n, off, pb, len)));
    SAME(pa[len] == pb[len] && (rc || !memcmp(pa, pb, len)));
    int why = rc ? which(old_msg) : READ;
    seen[why < 0 ? READ_DAMAGED : why]++;
    memset(pa, 0x5A, len + 1); memset(pb, 0x5A, len + 1);
    rc = OLD(o->plain(o, key, ctr, off, pa, len));
    SAME(rc == NEW(n->plain(n, key, ctr, off, pb, len)));
    SAME(pa[len] == pb[len] && (rc < 0 || !memcmp(pa, pb, len)));
    seen[rc < 0 ? PLAIN_FAILS : rc ? PLAIN : NOT_PLAIN]++;
}
// pieces near a range's start, at the end, and anywhere
static void same_pieces(Both *b, int pieces, size_t most) {
    const OldNcz *o = b->o; uint8_t ctr[16] = {0}; static const uint8_t none[16];
    for (int q = 0; q < pieces; q++) {
        const Rng *near = &o->r[below(o->nr)]; uint8_t key[16];
        uint64_t off = below(3) ? near->off + below(40) - 8 : below(9) ? NCZ_HEAD + below(o->nca - NCZ_HEAD) : below(NCZ_HEAD);
        memcpy(key, near->key >= 0 && below(4) ? o->keys[near->key] : none, 16); memcpy(ctr, near->ctr, 8);
        size_t len = 1 + (size_t)below(below(2) ? 0x40 : most);
        if (below(20) && off < o->nca && len > o->nca - off) len = (size_t)(o->nca - off);
        same_piece(b, off, len, key, ctr);
    }
    const Rng *last = &o->r[o->nr - 1]; memcpy(ctr, last->ctr, 8);
    for (uint64_t back = 0; back <= 18 && back <= o->nca - NCZ_HEAD; back += 1 + below(3)) for (uint64_t len = back ? back - 1 : 0; len <= back + 1; len++)
        same_piece(b, o->nca - back, (size_t)len, last->key >= 0 ? o->keys[last->key] : none, ctr);
}

// ---- tables only
static int check(const uint8_t *f, uint64_t size, uint64_t given) {
    Both b; file = f; file_size = size; file_given = given < size ? given : size;
    int why = open_both(&b);
    if (why) return why;
    SAME(old_ncz_store(b.o)->size == nx_ncz_store(b.n)->size && old_ncz_body(b.o) == nx_ncz_body(b.n) && old_ncz_solid(b.o) == nx_ncz_solid(b.n));
    for (int k = 0; k < 4; k++) { uint8_t key[16]; memset(key, k == 3 ? 7 : k, 16); SAME(old_ncz_keys(b.o, key) == nx_ncz_keys(b.n, key)); }
    seen[b.o->solid ? SOLID : BLOCKS]++; seen[NEAR_2_64] += b.o->nca > UINT64_MAX / 2;
    same_pieces(&b, 12, b.o->bexp > 16 ? 0x400 : 0x9000);
    close_both(&b);
    return OK;
}

// an NCZ of n ranges; its blocks' bytes are only counted. *tables: where its tables end
static uint8_t *make(uint64_t *size, uint64_t *tables) {
    uint64_t n = 1 + (below(8) ? below(8) : below(300)), off = below(3) ? 0xC00 + 0x200 * below(32) : 0x4000 + below(0x2000), nb = 0, sum = 1 + below(100);
    int bexp = below(3) ? 9 + (int)below(below(4) ? 6 : 16) : 0;
    uint8_t *f = calloc(1, NCZ_HEAD + 0x10 + 0x40 * n + 0x18 + 4 * (n * 0x3000 / 512 + 64)), *t = f + NCZ_HEAD + 0x10;
    memcpy(t - 0x10, "NCZSECTN", 8); memcpy(t - 8, &n, 8);
    for (uint64_t i = 0; i < n; i++, t += 0x40) {
        uint64_t len = below(9) ? 1 + below(0x3000) : 0, crypt = (uint64_t[]){ 3, 3, 4, 1, 5, 6 }[below(6)];
        if (below(3)) len &= ~15ull;
        if (i == n - 1 && off + len <= NCZ_HEAD) len = NCZ_HEAD + 1 + below(0x2000) - off;
        memcpy(t, &off, 8); memcpy(t + 8, &len, 8); memcpy(t + 0x10, &crypt, 8);
        memset(t + 0x20, (int)below(3), 16); memset(t + 0x30, (int)below(3), 16);
        off += len;
    }
    if (bexp) {
        uint64_t body = off - NCZ_HEAD, bs = 1ull << bexp;
        nb = (body + bs - 1) / bs; sum = 0;
        memcpy(t, "NCZBLOCK\2\1", 10); t[11] = (uint8_t)bexp; memcpy(t + 12, &nb, 4); memcpy(t + 16, &body, 8); t += 0x18;
        for (uint64_t i = 0; i < nb; i++, t += 4) {
            uint64_t len = i + 1 < nb ? bs : body - i * bs; uint32_t st = (uint32_t)(below(3) ? len : 1 + below(len));
            memcpy(t, &st, 4); sum += st;
        }
    }
    *tables = (uint64_t)(t - f); *size = *tables + sum;
    return f;
}
static void damage(uint8_t *f, uint64_t *size, uint64_t tables) {
    uint64_t n; memcpy(&n, f + NCZ_HEAD + 8, 8);
    uint8_t *t = f + NCZ_HEAD + 0x10, *b = t + 0x40 * n;
    for (uint64_t k = 1 + below(2); k; k--) {
        uint8_t *e = t + 0x40 * below(n);
        uint64_t wide = below(2) ? UINT64_MAX - below(0x8000) : rnd() >> below(64), small = below(9);
        switch (below(12)) {
        case 0: memcpy(f + NCZ_HEAD, below(2) ? "NCZSECT2" : "NCZSECTM", 8); break;
        case 1: memcpy(f + NCZ_HEAD + 8, below(2) ? &wide : &small, 8); break;
        case 2: memcpy(e + 0x10, below(4) ? &small : &wide, 8); break;
        case 3: memcpy(e, &wide, 8); break;
        case 4: memcpy(e + 8, below(2) ? &wide : &small, 8); break;
        case 5: { uint64_t off; e = t + 0x40 * (n - 1); memcpy(&off, e, 8); off = UINT64_MAX - off - below(3) + 1; memcpy(e + 8, &off, 8); } break;   // an end at 2^64
        case 6: *size = !below(3) ? (uint64_t)(b - f) : NCZ_HEAD + below(0x20) + below(tables + 48 - NCZ_HEAD - 0x10); break;
        case 7: *size -= *size - NCZ_HEAD > 0x20 ? below(3) : 0; break;
        case 8: if (b < f + tables) b[8 + below(below(2) ? 4 : 16)] = (uint8_t)below(below(2) ? 40 : 256); break;
        case 9: if (b + 0x1C <= f + tables) memcpy(b + 0x18 + 4 * below((uint64_t)(f + tables - b - 0x18) / 4), below(2) ? &small : &wide, 4); break;
        case 10: for (uint64_t i = 0; i < n; i++) memset(t + 0x40 * i + 8, 0, 8); break;
        default: f[NCZ_HEAD + below(tables - NCZ_HEAD)] ^= (uint8_t)(1 << below(8));
        }
    }
}

// a sound file: n ranges, all but the last of one byte, from 0xC00 to nca; blocks of 2^bexp bytes stored as they are, or solid (bexp 0) with one byte. at: the
// ends of its range table, block head, block table and data
static uint8_t *sound(uint64_t n, uint64_t nca, int bexp, uint64_t at[4]) {
    uint64_t body = nca - NCZ_HEAD, bs = 1ull << bexp, nb = bexp ? (body + bs - 1) / bs : 0;
    at[0] = NCZ_HEAD + 0x10 + 0x40 * n; at[1] = at[0] + (bexp ? 0x18 : 0); at[2] = at[1] + 4 * nb; at[3] = at[2] + (bexp ? body : 1);
    uint8_t *f = calloc(1, at[2]), *t = f + NCZ_HEAD;
    memcpy(t, "NCZSECTN", 8); memcpy(t + 8, &n, 8); t += 0x10;
    for (uint64_t i = 0; i < n; i++, t += 0x40) {
        uint64_t off = 0xC00 + i, len = i + 1 < n ? 1 : nca - off;
        memcpy(t, &off, 8); memcpy(t + 8, &len, 8); t[0x10] = 3; memset(t + 0x20, 7, 24);
    }
    if (bexp) { memcpy(t, "NCZBLOCK\2\1", 10); t[11] = (uint8_t)bexp; memcpy(t + 12, &nb, 4); memcpy(t + 16, &body, 8); t += 0x18; }
    for (uint64_t i = 0; i < nb; i++, t += 4) { uint32_t len = (uint32_t)(i + 1 < nb ? bs : body - i * bs); memcpy(t, &len, 4); }
    return f;
}
#define EDGE(name, no) (what = (name), round_no = (no))
static void edges(void) {
    enum { MAX = 0x10000 };
    uint64_t at[4]; uint8_t *f;
    for (int bexp = 0; bexp <= 9; bexp += 9) {
        const uint64_t counts[] = { 0, 1, MAX - 1, MAX, MAX + 1, MAX + 2, 4 * MAX - 1, 4 * MAX, 4 * MAX + 1 };
        for (size_t i = 0; i < sizeof counts / sizeof *counts; i++) {
            uint64_t n = counts[i];
            EDGE("ranges", n); f = sound(n, 0xC00 + n + 0x5000, bexp, at);
            SAME(check(f, at[3], at[2]) == (n && n <= MAX ? OK : COUNT)); free(f);
        }
        for (uint64_t nca = 0x3FFF; nca <= 0x4002; nca++) {
            EDGE("an NCA of", nca); f = sound(2, nca <= NCZ_HEAD ? NCZ_HEAD + 1 : nca, bexp, at);
            if (nca <= NCZ_HEAD) { uint64_t len = nca - 0xC01; memcpy(f + NCZ_HEAD + 0x58, &len, 8); }
            SAME(check(f, at[3], at[2]) == (nca > NCZ_HEAD ? OK : NO_BODY)); free(f);
        }
        f = sound(3, 0x4000 + 5 * 512 + 100, bexp, at);
        for (int k = -1; k < 4; k++) for (int d = -2; d <= 2; d++) {
            uint64_t size = (k < 0 ? NCZ_HEAD + 0x10 : at[k]) + (uint64_t)(int64_t)d;
            EDGE("a file of", size); check(f, size, at[2]);
        }
        SAME(check(f, at[3], at[2]) == OK && check(f, at[3] - 1, at[2]) == (bexp ? CUT : NO_DATA));
        for (uint64_t i = 0; bexp && i < 6; i++) {   // a block's stored size around its size; the file has room for what it has too many
            uint32_t len = i < 5 ? 512 : 100, sizes[] = { 0, 1, len - 1, len, len + 1, len + 2 };
            for (int k = 0; k < 6; k++) {
                memcpy(f + at[1] + 4 * i, &sizes[k], 4);
                EDGE("a stored size of", sizes[k]); SAME(check(f, at[3] + 2, at[2]) == (k == 0 || k > 3 ? BLOCK : OK));
            }
            memcpy(f + at[1] + 4 * i, &len, 4);
        }
        if (bexp) {   // a head that is cut and wrong: cut comes first
            EDGE("a cut block head", 0); f[at[0] + 8] = 3;
            SAME(check(f, at[1] - 1, at[2]) == TABLE_CUT && check(f, at[1], at[2]) == LAYOUT);
        }
        EDGE("an entry past the file's end", 0); file = f; file_size = at[3]; file_given = at[2];
        for (uint64_t off = AT; off < AT + 3; off++) {
            Both b; ent.off = off; ent.size = at[3]; b.o = NULL; b.n = NULL;
            int rc = OLD(old_ncz_open(&b.o, &con, &ent)); SAME(rc == NEW(nx_ncz_open(&b.n, &con, &ent)));
            SAME(!rc == (off == AT && !bexp) || (bexp && rc)); if (rc) { int w = which(old_msg); SAME(w >= 0); seen[w]++; }
            close_both(&b);
        }
        ent.off = AT; free(f);
    }
    for (int bexp = 8; bexp <= 25; bexp++) {
        EDGE("block exponent", (uint64_t)bexp); f = sound(1, 0x4000 + 1000, bexp, at);
        SAME(check(f, at[3], at[2]) == (bexp < 9 || bexp > 24 ? BSIZE : OK)); free(f);
    }
}

// ---- files with a body
typedef struct Buf { uint8_t *p; size_t n, cap; } Buf;
static uint8_t *put(Buf *b, const void *p, size_t n) {
    if (b->cap < b->n + n) { b->cap = 2 * (b->n + n); b->p = realloc(b->p, b->cap); if (!b->p) abort(); }
    uint8_t *at = b->p + b->n; if (p) memcpy(at, p, n); else memset(at, 0, n);
    b->n += n; return at;
}
// a zstd frame of raw and RLE blocks (RFC 8878): with its content size as one segment (a block), or with a window of 2^wlog (a stream). ends: its last block says so
static void frame(Buf *o, const uint8_t *p, size_t n, int wlog, int ends) {
    uint32_t magic = 0xFD2FB528u, size = (uint32_t)n; uint8_t h[2] = { 0xA0, 0 };
    size_t at = 0, most = 128 << 10;
    put(o, &magic, 4);
    if (wlog) { h[0] = 0; h[1] = (uint8_t)((wlog - 10) << 3); put(o, h, 2); } else { put(o, h, 1); put(o, &size, 4); if (n < most) most = n; }
    do {
        size_t k = n - at < most ? n - at : most; int rle = k > 1 && !memcmp(p + at, p + at + 1, k - 1);
        uint32_t b = (uint32_t)(ends && at + k == n) | (uint32_t)rle << 1 | (uint32_t)k << 3;
        put(o, &b, 3); put(o, p + at, rle ? 1 : k); at += k;
    } while (at < n);
}
enum { WHOLE, FLIPPED, CUT_OFF, LONGER, SHORTER, WIDE, OPEN, GARBLED, HARMS };   // SHORTER: the ranges say less than the stream holds; OPEN: it does not end; GARBLED: nor go on, and that is only
// seen past the body, as its stream's first MiB, read at once, ends with it (6 bytes, and 3 for each of 8 blocks)
static void body_file(Buf *f, uint64_t body, int bexp, int harm) {
    uint64_t n = 1 + below(12), off = below(3) ? 0xC00 : NCZ_HEAD + below(body < 0x2000 ? body : 0x2000), end = NCZ_HEAD + body; f->n = 0;
    uint8_t *h = put(f, NULL, NCZ_HEAD + 0x10 + 0x40 * n); for (int i = 0; i < NCZ_HEAD; i++) h[i] = (uint8_t)rnd();
    memcpy(h + NCZ_HEAD, "NCZSECTN", 8); memcpy(h + NCZ_HEAD + 8, &n, 8);
    for (uint64_t i = 0; i < n; i++) {
        uint8_t *t = h + NCZ_HEAD + 0x10 + 0x40 * i; uint64_t len = i + 1 < n ? below((end - off) / 2 + 1) : end - off, crypt = (uint64_t[]){ 3, 3, 4, 1 }[below(4)];
        if (below(2)) len &= ~15ull;
        if (i + 1 == n) len = end - off;
        memcpy(t, &off, 8); memcpy(t + 8, &len, 8); memcpy(t + 0x10, &crypt, 8); memset(t + 0x20, (int)below(3), 16); memset(t + 0x30, (int)below(200), 8); off += len;
    }
    uint64_t held = body + (harm == SHORTER ? 1 + below(200000) : 0);
    uint8_t *b = malloc(held); if (!b) abort();
    for (uint64_t i = 0; i < held; ) {   // runs, which become RLE blocks, and noise
        uint64_t k = 1 + below(below(3) ? 600000 : 5000); if (k > held - i) k = held - i;
        if (harm != GARBLED && (body > 1 << 20 ? below(8) : below(2))) memset(b + i, (int)rnd(), k); else for (uint64_t j = 0; j < k; j++) b[i + j] = (uint8_t)rnd();
        i += k;
    }
    if (bexp) {
        uint64_t bs = 1ull << bexp; uint32_t nb = (uint32_t)((body + bs - 1) / bs); size_t head = f->n; Buf z = {0};
        h = put(f, NULL, 0x18 + 4ull * nb); memcpy(h, "NCZBLOCK\2\1", 10); h[11] = (uint8_t)bexp; memcpy(h + 12, &nb, 4); memcpy(h + 16, &body, 8);
        for (uint32_t i = 0; i < nb; i++) {
            size_t k = (size_t)(i + 1 < nb ? bs : body - i * bs); z.n = 0; frame(&z, b + i * bs, k, 0, 1);
            uint32_t st = (uint32_t)(z.n < k ? z.n : k); put(f, z.n < k ? z.p : b + i * bs, st); memcpy(f->p + head + 0x18 + 4ull * i, &st, 4);
        }
        free(z.p);
    } else { frame(f, b, held, harm == WIDE ? 28 : 23, harm < OPEN); if (harm == GARBLED) put(f, "\377\377\377", 3); }
    free(b);
    if (harm == LONGER) { uint8_t junk[9]; for (int i = 0; i < 9; i++) junk[i] = (uint8_t)rnd(); put(f, junk, 1 + below(9)); }
    size_t data = NCZ_HEAD + 0x10 + 0x40 * n;
    if (harm == CUT_OFF) { size_t k = 1 + below(below(2) ? 4 : f->n - data); f->n -= k < f->n - data ? k : 1; }
    if (harm == FLIPPED) f->p[below(2) ? f->n - 1 - below(f->n - data) : data + below(f->n - data < 40 ? f->n - data : 40)] ^= (uint8_t)(1 << below(8));
}

static char dir[600];
typedef struct Ticks { long calls, stop_at; uint64_t sum, mix; } Ticks;
static void tick(void *user, uint64_t bytes) { Ticks *t = user; t->calls++; t->sum += bytes; t->mix = t->mix * 31 + bytes; if (t->calls == t->stop_at) nx_stop = 1; }
static int lowest_fd(void) { int fd = dup(1); close(fd); return fd; }

// unpacked or checked by both; the number of the failure
static int prepare_both(Both *b, const char *under, long stop_at) {   // under: a folder of dir, that each has its own in; NULL: only hashed
    char to[2][700]; for (int i = 0; i < 2; i++) snprintf(to[i], sizeof to[i], "%s/%s%s", dir, under ? under : "", i ? "new" : "old");
    uint8_t a[32], c[32]; Ticks t = { .stop_at = stop_at }, u = t; memset(a, 1, 32); memset(c, 1, 32);
    long at[3] = { fail_alloc, fail_read, fail_write }; int twice = b->o->tmp >= 0, no_ticks = !stop_at && !below(4);
    writes = 0; nx_stop = stop_at < 0;   // stopped before it began, or at a tick
    int rc = OLD(old_ncz_prepare(b->o, under ? to[0] : NULL, a, no_ticks ? NULL : tick, &t));
    writes = 0; nx_stop = stop_at < 0; fail_alloc = at[0]; fail_read = at[1]; fail_write = at[2];
    SAME(rc == NEW(nx_ncz_prepare(b->n, under ? to[1] : NULL, c, no_ticks ? NULL : tick, &u)));
    nx_stop = 0; fail_alloc = fail_read = fail_write = 0;
    SAME(!memcmp(a, c, 32) && t.calls == u.calls && t.sum == u.sum && t.mix == u.mix);
    int why = !rc ? (!b->o->solid ? CHECKED : under ? UNPACKED : HASHED) : which(old_msg);
    if (why < 0) { SAME(strstr(old_msg, "does not decompress")); why = BAD_BLOCK; }
    SAME(twice ? why == TWICE : why != TWICE); seen[why]++;
    return why;
}
static int no_folders(void) {   // both are empty and go
    char p[700]; int left = 0;
    for (int i = 0; i < 2; i++) { snprintf(p, sizeof p, "%s/%s", dir, i ? "new" : "old"); left |= rmdir(p) && errno != ENOENT; }
    return !left;
}
static void bodies(int rounds, int big) {
    Buf f = {0};
    for (int i = 0; i < rounds; i++) {
        EDGE(big ? "a large body" : "a body", (uint64_t)i);
        uint64_t body = big ? 5000000 + below(14000000) : 1 + below(below(4) ? 60000 : 900000);
        int bexp = i % 2 ? big ? 14 + i % 11 : 9 + (int)below(11) : 0, harm = (int)below(big ? 6 : HARMS + 4); if (harm >= HARMS || (big && harm > CUT_OFF)) harm = WHOLE;
        if (harm == GARBLED) body = (1 << 20) - 30;
        body_file(&f, body, bexp, harm);
        // at its exact size: AddressSanitizer sees a read past it
        uint8_t *g = malloc(f.n); if (!g) abort();
        memcpy(g, f.p, f.n); file = g; file_size = file_given = f.n;
        snprintf(ent.name, sizeof ent.name, "%.*s.ncz", (int)below(60), "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
        if (!below(10)) strcpy(ent.name, "no/such.ncz");   // a body file that cannot be made
        threads = 1 + (int)below(6); int refuses = !below(3); old_ncz_test_unlinked_refuses(refuses); nx_ncz_test_unlinked_refuses(refuses);
        Both b; int fds = lowest_fd();
        if (open_both(&b) == OK) {
            same_pieces(&b, 4, 0x9000);
            const char *into = below(5) ? below(16) < 14 ? "" : below(2) ? "file/" : "gone/" : NULL;
            if (!below(4)) *(below(3) ? &fail_write : &fail_read) = 1 + (long)below(4);
            prepare_both(&b, into, below(big ? 2 : 5) ? 0 : (long)below(4) - 1);
            prepare_both(&b, into, 0);
            same_pieces(&b, big ? 10 : 25, big ? 3000000 : 0x9000);
            close_both(&b);
        }
        SAME(lowest_fd() == fds && no_folders());
        free(g);
    }
    free(f.p); strcpy(ent.name, "abc.ncz");
}

// every allocation and every read of a small file failing in turn
static void failing(void) {
    Buf f = {0};
    for (int i = 0; i < 12; i++) {
        body_file(&f, 30000 + 1000 * (uint64_t)i, i % 2 ? 12 : 0, WHOLE); file = f.p; file_size = file_given = f.n; threads = 1;
        for (int kind = HEAP ? 0 : 1; kind < 2; kind++) for (long k = 1, more = 1; more; k++) {
            _Atomic long *n = kind ? &fail_read : &fail_alloc; Both b; more = 0; EDGE(kind ? "a failing read" : "a failing allocation", (uint64_t)k);
            old_ncz_thread_done(); nx_ncz_thread_done();
            long before = live;
            *n = k; int why = open_both(&b); more |= why != OK;
            if (why == OK) {
                if (b.o->solid || kind) { *n = k; int w = prepare_both(&b, "", 0); more |= w == NO_MEMORY || w == READ_FAILS; }
                uint8_t x[2][5000]; NxStore *o = old_ncz_store(b.o), *s = nx_ncz_store(b.n);   // a partial block, a whole one
                *n = k; int rc = OLD(o->raw(o, NCZ_HEAD + 100, x[0], 5000)); more |= rc && !b.o->solid; *n = k;
                SAME(rc == NEW(s->raw(s, NCZ_HEAD + 100, x[1], 5000))); *n = 0;
                SAME(rc || !memcmp(x[0], x[1], 5000));
                close_both(&b);
            }
            old_ncz_thread_done(); nx_ncz_thread_done();
#ifdef __APPLE__   // glibc keeps some of an ended thread's memory
            SAME(live == before);
#else
            (void)before;
#endif
        }
        if (i % 2 && HEAP) {   // the check on several threads: which of them has no memory is open, that it fails or the hash is right is not
            threads = 4; uint8_t want[32], got[32]; Both b; EDGE("a check without memory", (uint64_t)i);
            SAME(open_both(&b) == OK && !old_ncz_prepare(b.o, NULL, want, NULL, NULL));
            for (long k = 1; k < 30; k++) {
                msg[0] = 0; fail_alloc = k; int rc = nx_ncz_prepare(b.n, NULL, got, NULL, NULL); fail_alloc = 0;
                SAME(rc ? msg[0] != 0 : !memcmp(want, got, 32));
            }
            close_both(&b);
        }
    }
    SAME(no_folders()); free(f.p);
}

// one NCZ read by several threads at once, each with its own cache of the last block, which goes with the thread
typedef struct Reader { NxNcz *z[2]; const uint8_t *want[2]; size_t n; uint64_t seed; int bad; } Reader;
static void *reader(void *arg) {
    Reader *r = arg; uint8_t *p = malloc(100000); uint64_t s = r->seed;
    for (int i = 0; i < 400 && !r->bad; i++) {
        s = s * 6364136223846793005ull + 1442695040888963407ull;
        int w = (int)(s >> 60 & 1); size_t off = (size_t)(s >> 20) % r->n, len = 1 + (size_t)(s >> 33) % 99999; if (len > r->n - off) len = r->n - off;
        NxStore *st = nx_ncz_store(r->z[w]); r->bad = st->raw(st, off, p, len) || memcmp(p, r->want[w] + off, len);
    }
    if (r->seed & 1) nx_ncz_thread_done();
    free(p); return NULL;
}
static void on_threads(void) {
    EDGE("several threads", 0);
    Buf f = {0}; body_file(&f, 700000, 14, WHOLE); file = f.p; file_size = file_given = f.n;
    Both b[2]; uint8_t *want[2]; size_t n = NCZ_HEAD + 700000; Reader r[8]; pthread_t th[8];
    for (int i = 0; i < 2; i++) { SAME(open_both(&b[i]) == OK); want[i] = malloc(n); NxStore *o = old_ncz_store(b[i].o); SAME(!o->raw(o, 0, want[i], n)); }
    for (int i = 0; i < 8; i++) { r[i] = (Reader){ { b[0].n, b[1].n }, { want[0], want[1] }, n, (uint64_t)i + 7, 0 }; SAME(!pthread_create(&th[i], NULL, reader, &r[i])); }
    for (int i = 0; i < 8; i++) { pthread_join(th[i], NULL); SAME(!r[i].bad); }
    for (int i = 0; i < 2; i++) { close_both(&b[i]); free(want[i]); }
    free(f.p);
}

int main(int argc, char **argv) {
    int part = argc > 1 ? atoi(argv[1]) : 50; const char *td = getenv("TMPDIR"); char path[700];
    snprintf(dir, sizeof dir, "%s/nx_ncz-XXXXXX", td && *td ? td : "/tmp"); if (!mkdtemp(dir)) { perror(dir); return 2; }
    snprintf(path, sizeof path, "%s/file", dir); { FILE *x = fopen(path, "w"); if (!x) return 2; fclose(x); }
    edges();
    for (int round = 0; round < 120 * part; round++) {
        uint64_t size, tables;
        EDGE("random round", (uint64_t)round);
        uint8_t *whole = make(&size, &tables);
        if (below(2)) damage(whole, &size, tables);
        uint64_t given = size < tables ? size : tables; uint8_t *f = calloc(1, given);   // ends with the file: AddressSanitizer sees a read past a cut table
        memcpy(f, whole, given); free(whole);
        check(f, size, given); free(f);
    }
    bodies(20 * part, 0); bodies(part / 3, 1); failing(); on_threads();
    old_ncz_thread_done(); nx_ncz_thread_done(); free(pa); free(pb); unlink(path);
    int missing = rmdir(dir) != 0; if (missing) printf("something was left in the folder\n");
    for (int i = 0; i < STATES; i++) { printf("%s%s %ld", i ? ", " : "", state[i].name, seen[i]); missing |= seen[i] < 2 && !(i == NO_MEMORY && !HEAP); }
    printf("\n%s\n", missing ? "a state was hardly reached" : "the same");
    return missing;
}
