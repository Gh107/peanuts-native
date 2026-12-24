// NCZ tables, sound and damaged, solid and in blocks, through the C before (old_nx_ncz.h) and today's nx_ncz_open over nx_ncz.rs: the same refusals in the same
// words, ranges and blocks, and for pieces of the NCA the same bytes, blocks and ends. First the files at every limit, then random ones. Fails too when a
// state it is there for was never reached. tests/test_nx_ncz_old_c.py builds and runs it.
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
// the file nx_ncz.c reads is in memory: the NCZ lies AT bytes into it
enum { AT = 3 };
static const uint8_t *file; static uint64_t file_size;
#define fstat(fd, s) ((s)->st_size = (off_t)(AT + file_size), 0)
#include "../../../../engine/peanuts/import/nx_ncz.c"
#undef fstat
#include "old_nx_ncz.h"

static char new_msg[512];
void nx_err(const char *fmt, ...) { va_list a; va_start(a, fmt); vsnprintf(new_msg, sizeof new_msg, fmt, a); va_end(a); }
const char *nximport_last_error(void) { return new_msg; }
int nx_pread_all(int fd, void *buf, size_t n, uint64_t off) {
    (void)fd;
    if (off < AT || off - AT > file_size || n > file_size - (off - AT)) { nx_err("a read outside the NCZ"); return -1; }
    memcpy(buf, file + (off - AT), n); return 0;
}
// what only decompressing needs
_Atomic int nx_stop;
int nx_threads(void) { return 1; }
ZSTD_DCtx *ZSTD_createDCtx(void) { return NULL; }
size_t ZSTD_freeDCtx(ZSTD_DCtx *d) { (void)d; return 0; }
size_t ZSTD_DCtx_setParameter(ZSTD_DCtx *d, int param, int value) { (void)d; (void)param; (void)value; return 0; }
size_t ZSTD_decompressDCtx(ZSTD_DCtx *d, void *dst, size_t cap, const void *src, size_t n) { (void)d; (void)dst; (void)cap; (void)src; (void)n; return 0; }
size_t ZSTD_decompressStream(ZSTD_DCtx *d, ZSTD_outBuffer *out, ZSTD_inBuffer *in) { (void)d; (void)out; (void)in; return 0; }
unsigned ZSTD_isError(size_t code) { (void)code; return 1; }
const char *ZSTD_getErrorName(size_t code) { (void)code; return ""; }
int ZSTD_getErrorCode(size_t code) { (void)code; return 0; }

enum { SOLID = REFUSALS, BLOCKS, GAP_FIRST, BELOW_HEAD, SEVERAL_RANGES, MID_BLOCK, PLAIN, PLAIN_TO_END, NOT_PLAIN, NEAR_2_64, STATES };
static const char *const state_name[STATES] = { "accepted", "small", "newer", "no magic", "count", "XTS", "type", "wraps", "gap", "no body", "layout", "block size",
    "mismatch", "table cut", "no data", "block", "cut", "solid", "blocks", "plain bytes first", "range below 0x4000", "piece over ranges",
    "piece inside a cipher block", "held plain", "held plain to the NCA's end", "not held plain", "NCA near 2^64" };
static long seen[STATES];
static uint64_t rng = 0x9E3779B97F4A7C15ull;
static uint64_t rnd(void) { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; return rng * 0x2545F4914F6CDD1Dull; }
static uint64_t below(uint64_t n) { return rnd() % n; }
static const char *what = "random"; static uint64_t round_no;
#define SAME(c) do { if (!(c)) { printf("line %d: %s, %s %llu\n  old: %s\n  new: %s\n", __LINE__, #c, what, (unsigned long long)round_no, old_msg, new_msg); exit(1); } } while (0)

static void same_piece(const Old *o, NxNcz *z, uint64_t off, uint64_t len, const uint8_t key[16], const uint8_t ctr[8]) {
    static uint8_t a[0x9000], b[0x9000];
    const NczMap *m = &z->m;
    SAME(old_unit_end(o, off) == st_unit_end(&z->st, off));
    int plain = old_is_plain(o, key, ctr, off, len);
    SAME(plain == nx_ncz_is_plain(m, key, ctr, off, len));
    seen[plain ? PLAIN : NOT_PLAIN]++; seen[PLAIN_TO_END] += plain && len == o->nca - off;
    if (off < NCZ_HEAD || off >= o->nca) return;
    if (len > o->nca - off) len = o->nca - off;
    memset(a, 0x5A, sizeof a); memset(b, 0x5A, sizeof b);
    encrypt_again(o, off, a, (size_t)len); nx_ncz_encrypt(m, off, b, (size_t)len);
    SAME(!memcmp(a, b, sizeof a));
    const Rng *r = find_rng(o, off);
    seen[SEVERAL_RANGES] += r && r->end - off < len; seen[MID_BLOCK] += (off & 15) != 0;
    for (uint64_t p = off - NCZ_HEAD, left = len; o->nblk && left; ) {   // as body_read went through a read
        uint32_t i = (uint32_t)(p >> o->bexp); uint64_t in = p & (o->bsize - 1), bl = blk_len(o, i);
        size_t k = left; if (k > bl - in) k = (size_t)(bl - in);
        NczBlock x;
        SAME(nx_ncz_block(m, p, left, &x) == k && x.i == i && x.at == in && x.len == bl && x.off == o->boff[i] && x.stored == o->bst[i]);
        p += k; left -= k;
    }
}

// the NCZ in the first size bytes of f, opened by both and read; the number of its refusal
static int check(const uint8_t *f, uint64_t size) {
    static NxContainer c = { .path = "dir/x.nsz" }; NxEntry e = { .name = "abc.ncz", .off = AT, .size = size };
    Old o = {0}; NxNcz *z;
    file = f; file_size = size; new_msg[0] = 0;
    int why = old_open(&o, "x.nsz", "abc.ncz", f, size), rc = nx_ncz_open(&z, &c, &e);
    SAME(!why == !rc && !strcmp(old_msg, new_msg));
    seen[why]++;
    if (!why) {
        const NczMap *m = &z->m;
        SAME(o.nca == m->nca && o.nca == z->st.size && o.data == m->data && o.nr == m->nr && (uint32_t)o.nkeys == m->nkeys && o.nblk == m->nblk && o.bexp == m->bexp && o.solid == !m->nblk);
        for (uint32_t i = 0; i < o.nr; i++) {
            const Rng *a = &o.r[i]; const NczRange *b = &m->r[i];
            SAME(a->off == b->off && a->end == b->end && a->crypt == b->crypt && !memcmp(a->ctr, b->ctr, 8) && (a->key == b->key || (a->crypt == 1 && b->key == -1)));
        }
        SAME(!memcmp(o.keys, m->keys, 16 * (size_t)o.nkeys));
        seen[o.solid ? SOLID : BLOCKS]++;
        seen[GAP_FIRST] += o.r[0].off == NCZ_HEAD && o.r[0].crypt == 1; seen[BELOW_HEAD] += o.r[0].off < NCZ_HEAD; seen[NEAR_2_64] += o.nca > UINT64_MAX / 2;
        for (int q = 0; q < 40; q++) {
            const Rng *near = &o.r[below(o.nr)];
            uint64_t off = below(3) ? near->off + below(40) - 8 : NCZ_HEAD + below(o.nca - NCZ_HEAD), len = 1 + below(below(2) ? 0x40 : 0x9000);
            uint8_t key[16]; memset(key, below(4) ? (near->key >= 0 && o.nkeys ? o.keys[near->key][0] : 0) : (int)below(3), 16);
            same_piece(&o, z, off, len, key, near->ctr);
        }
        const Rng *last = &o.r[o.nr - 1]; static const uint8_t none[16];
        for (uint64_t back = 0; back <= 18 && back <= o.nca - NCZ_HEAD; back++) for (uint64_t len = back ? back - 1 : 0; len <= back + 1; len++)
            same_piece(&o, z, o.nca - back, len, last->key >= 0 && o.nkeys ? o.keys[last->key] : none, last->ctr);
    }
    nx_ncz_close(rc ? NULL : z);
    free(o.r); free(o.keys); free(o.aes); free(o.boff); free(o.bst);
    return why;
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
            uint64_t len = i + 1 < nb ? bs : body - i * bs; uint32_t st = (uint32_t)(below(3) ? 1 + below(len) : len);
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
        case 6: *size = !below(3) ? (uint64_t)(b - f) : NCZ_HEAD + 0x10 + below(tables + 64 - NCZ_HEAD - 0x10); break;
        case 7: *size -= *size - NCZ_HEAD > 0x20 ? below(3) : 0; break;
        case 8: if (b < f + tables) b[8 + below(below(2) ? 4 : 16)] = (uint8_t)below(below(2) ? 40 : 256); break;
        case 9: if (b + 0x1C <= f + tables) memcpy(b + 0x18 + 4 * below((uint64_t)(f + tables - b - 0x18) / 4), below(2) ? &small : &wide, 4); break;
        case 10: for (uint64_t i = 0; i < n; i++) memset(t + 0x40 * i + 8, 0, 8); break;
        default: f[NCZ_HEAD + below(tables - NCZ_HEAD)] ^= (uint8_t)(1 << below(8));
        }
    }
}

// a sound file: n ranges, all but the last of one byte, from 0xC00 to nca; blocks of 2^bexp bytes stored as they are, or solid (bexp 0) with one byte. at: the
// ends of its range table, block head, block table and data. Some spare bytes follow
static uint8_t *sound(uint64_t n, uint64_t nca, int bexp, uint64_t at[4]) {
    uint64_t body = nca - NCZ_HEAD, bs = 1ull << bexp, nb = bexp ? (body + bs - 1) / bs : 0;
    at[0] = NCZ_HEAD + 0x10 + 0x40 * n; at[1] = at[0] + (bexp ? 0x18 : 0); at[2] = at[1] + 4 * nb; at[3] = at[2] + (bexp ? body : 1);
    uint8_t *f = calloc(1, at[3] + 0x40), *t = f + NCZ_HEAD;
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
            SAME(check(f, at[3]) == (n && n <= MAX ? OK : COUNT)); free(f);
        }
        for (uint64_t nca = 0x3FFF; nca <= 0x4002; nca++) {
            EDGE("an NCA of", nca); f = sound(2, nca < NCZ_HEAD ? NCZ_HEAD : nca, bexp, at);
            if (nca < NCZ_HEAD) { uint64_t len = nca - 0xC01; memcpy(f + NCZ_HEAD + 0x58, &len, 8); }
            SAME(check(f, at[3]) == (nca > NCZ_HEAD ? OK : NO_BODY)); free(f);
        }
        f = sound(3, 0x4000 + 5 * 512 + 100, bexp, at);
        for (int k = -1; k < 4; k++) for (int d = -2; d <= 2; d++) {
            uint64_t size = (k < 0 ? NCZ_HEAD + 0x10 : at[k]) + (uint64_t)(int64_t)d;
            EDGE("a file of", size); check(f, size);
        }
        SAME(check(f, at[3]) == OK && check(f, at[3] - 1) == (bexp ? CUT : NO_DATA));
        for (uint64_t i = 0; bexp && i < 6; i++) {   // a block's stored size around its size; the spare bytes hold what it has too many
            uint32_t len = i < 5 ? 512 : 100, sizes[] = { 0, 1, len - 1, len, len + 1, len + 2 };
            for (int k = 0; k < 6; k++) {
                memcpy(f + at[1] + 4 * i, &sizes[k], 4);
                EDGE("a stored size of", sizes[k]); SAME(check(f, at[3] + 2) == (k == 0 || k > 3 ? BLOCK : OK));
            }
            memcpy(f + at[1] + 4 * i, &len, 4);
        }
        if (bexp) {   // a head that is cut and wrong: cut comes first
            EDGE("a cut block head", 0); f[at[0] + 8] = 3;
            SAME(check(f, at[1] - 1) == TABLE_CUT && check(f, at[1]) == LAYOUT);
        }
        free(f);
    }
    for (int bexp = 8; bexp <= 25; bexp++) {
        EDGE("block exponent", (uint64_t)bexp); f = sound(1, 0x4000 + 1000, bexp, at);
        SAME(check(f, at[3]) == (bexp < 9 || bexp > 24 ? BSIZE : OK)); free(f);
    }
}

int main(int argc, char **argv) {
    int rounds = argc > 1 ? atoi(argv[1]) : 6000;
    edges();
    for (int round = 0; round < rounds; round++) {
        uint64_t size, tables;
        EDGE("random round", (uint64_t)round);
        uint8_t *whole = make(&size, &tables);
        if (below(2)) damage(whole, &size, tables);
        uint8_t *f = calloc(1, size);   // ends with the file: AddressSanitizer sees a read past a cut table
        memcpy(f, whole, size < tables ? size : tables); free(whole);
        check(f, size); free(f);
    }
    int missing = 0;
    for (int i = 0; i < STATES; i++) { printf("%s%s %ld", i ? ", " : "", state_name[i], seen[i]); missing |= seen[i] < 2; }
    printf("\n%s\n", missing ? "a state was hardly reached" : "the same");
    return missing;
}
