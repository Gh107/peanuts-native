// SPDX-License-Identifier: GPL-3.0-only
// The importer's check of an NCA section against its hash layers (engine/peanuts/import/nx_verify.c over crates/rt-host/src/nx_verify.rs) against the C it was
// (old_nx_verify.h): random sections with their layers, whole and damaged, set up and read through both; the same answers, error texts and counts of checked
// blocks after every step. It also fails when a state was not reached. Built and run by tests/test_nca_verify_old_c.py.
#include <pthread.h>
#include "old_nx_verify.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))

static char last[1024];
void nx_err(const char *fmt, ...) { va_list ap; va_start(ap, fmt); vsnprintf(last, sizeof last, fmt, ap); va_end(ap); }
const char *nximport_last_error(void) { return last; }

// The section: its bytes, and a place no read may touch
static uint8_t img[1 << 20];
static uint64_t total, bad_at;
int nx_sec_read_unchecked(NxNca *n, int s, uint64_t off, void *buf, size_t len) {
    (void)n; (void)s;
    if (off > total || len > total - off || (bad_at >= off && bad_at < off + len)) { nx_err("no bytes at %llu + %zu", (unsigned long long)off, len); return -1; }
    memcpy(buf, img + off, len);
    return 0;
}

static void put32(uint8_t *p, uint32_t v) { memcpy(p, &v, 4); }
static void put64(uint8_t *p, uint64_t v) { memcpy(p, &v, 8); }
static uint64_t blocks(uint64_t size, uint64_t bs) { return (size + bs - 1) / bs; }

// The hashes of the first nb blocks of a level into the level above
static void hash_level(uint64_t off, uint64_t size, uint64_t nb, uint32_t bs, int pad, uint8_t *out) {
    static uint8_t b[1 << 14];
    for (uint64_t i = 0; i < nb; i++) {
        size_t n = size - i * bs < bs ? size - i * bs : bs;
        memset(b, 0, bs); memcpy(b, img + off + i * bs, n);
        nx_sha256(b, pad ? bs : n, out + 32 * i);
    }
}
static uint32_t data_block;
static uint64_t data_off, data_size;
static uint64_t some_size(uint32_t bs) {   // at, one short of and one past a block's end, and anywhere
    uint64_t k = bs <= 256 && !R(4) ? 129 + R(200) : R(40);   // some with bits in several words
    switch (R(5)) {
    case 0: return R(3) ? k * bs : 0;
    case 1: return k * bs + 1;
    case 2: return k * bs + bs - 1;
    default: return rnd() % (40ull * bs);
    }
}
static void ivfc(uint8_t *h) {
    uint64_t off[6], sz[6], used[6], at = R(4) * 16;
    uint32_t order[6];
    for (int i = 0; i < 6; i++) order[i] = i < 5 ? 6 + R(5) : 4 + R(9);
    sz[5] = used[5] = some_size(1u << order[5]);
    for (int i = 4; i >= 0; i--) {   // now and then longer than the level below needs, by a few hashes or by blocks; the first stays in one block
        uint64_t need = 32 * blocks(used[i + 1], 1u << order[i + 1]);
        used[i] = need; sz[i] = need + (R(3) ? 0 : 32 * R(R(2) ? 4 : 100));
        if (!i) while (used[0] > 1u << order[0]) order[0]++;
    }
    for (int i = 0; i < 6; i++) { off[i] = at; at += sz[i] + R(3) * 16; }
    total = at;
    memset(img, 0, total);
    for (uint64_t i = 0; i < sz[5]; i++) img[off[5] + i] = (uint8_t)rnd();
    memcpy(h, "IVFC", 4); put32(h + 8, 0x20); put32(h + 12, 7);
    for (int i = 5; i >= 0; i--) {
        uint8_t *r = h + 0x10 + 0x18 * i;
        put64(r, off[i]); put64(r + 8, sz[i]); put32(r + 16, order[i]);
        hash_level(off[i], sz[i], blocks(used[i], 1u << order[i]), 1u << order[i], 1, i ? img + off[i - 1] : h + 0xC0);
    }
    data_off = off[5]; data_size = sz[5]; data_block = 1u << order[5];
}
static void table(uint8_t *h) {
    uint32_t bs = R(3) ? 16u << R(9) : 1 + R(5000);
    uint64_t size = some_size(bs), nb = blocks(size, bs), toff = R(100), tsz = 32 * nb + (R(3) ? 0 : R(200)), off = toff + tsz + R(100);
    total = off + size + R(50);
    memset(img, 0, total);
    for (uint64_t i = 0; i < size; i++) img[off + i] = (uint8_t)rnd();
    hash_level(off, size, nb, bs, 0, img + toff);
    nx_sha256(img + toff, tsz, h);
    put32(h + 0x20, bs); put32(h + 0x24, 2); put64(h + 0x28, toff); put64(h + 0x30, tsz); put64(h + 0x38, off); put64(h + 0x40, size);
    data_off = off; data_size = size; data_block = bs;
}

static long diffs;
static int say(int same, const char *what, const char *a, const char *b) { if (!same && diffs++ < 10) printf("DIFF %s: C '%s', Rust '%s'\n", what, a, b); return same; }

// The states a run must reach, by the words of their errors
static const char *const words[] = {"no section", "the header of its", "has no base yet", "lies outside it", "of its RomFS is ", "the hash table of its ExeFS lies",
    "the hash table of its ExeFS does not", "blocks and only", "the data of its RomFS has", "the data of its ExeFS has", "hash level 1 of its RomFS does not", "hash level 5 of its RomFS does not",
    "hash level 3 of its RomFS cannot", "hash level 1 of its ExeFS cannot", "of its RomFS do not match", "of its ExeFS do not match", "cannot be read at"};
enum { WORDS = sizeof words / sizeof *words };
static long seen[WORDS], whole, unchecked, empty_data, short_last, many;
static void note(void) { for (int i = 0; i < WORDS; i++) seen[i] += strstr(last, words[i]) != NULL; }

static void field(uint8_t *h, int romfs) {   // a header that lies: a field at a limit or random
    static const uint64_t v[] = {0, 1, 3, 4, 24, 25, 31, 32, 64, 1000, 16u << 20, (16u << 20) + 1, 64u << 20, 256u << 20, (256u << 20) + 32, 1ull << 40, 1ull << 63, ~0ull};
    uint64_t x = v[R(sizeof v / sizeof *v)];
    if (R(4) == 0) x = total - R(3);
    if (romfs) {
        int i = R(6); uint8_t *r = h + 0x10 + 0x18 * i;
        switch (R(8)) {
        case 0: h[R(16)] ^= 1; break;
        case 1: put32(r + 16, (uint32_t)x); break;
        case 2: case 3: put64(r, x); break;
        case 4: case 5: put64(r + 8, x); break;
        default: { uint64_t sz; memcpy(&sz, r + 8, 8); put64(r + 8, R(2) ? sz / 2 : sz + 32); } }
    } else {
        int at = 0x20 + 4 * R(10);
        if (at < 0x28) put32(h + at, (uint32_t)x); else put64(h + (at & ~7), x);
    }
}

typedef struct Job { NxNca *n; int s, rc; uint64_t seed; } Job;
static void *reader(void *p) {
    Job *j = p; uint64_t x = j->seed;
    for (uint64_t at = 0; at < total; ) {
        x = x * 6364136223846793005ull + 1442695040888963407ull;
        size_t len = 1 + (x >> 33) % 3000; if (len > total - at) len = total - at;
        NxCheck *k = j->n->sec[j->s].check;
        j->rc |= k->read(k, j->n, j->s, at, img + at, len);
        at += len;
    }
    return NULL;
}

static void one(void) {
    static NxNca a, b; static NxBktr bk; static NxSparse sp;
    memset(&a, 0, sizeof a);
    snprintf(a.id, sizeof a.id, "nca"); bad_at = ~0ull;
    int s = R(4), romfs = R(2); NxSection *S = &a.sec[s];
    uint8_t *fh = a.hdr + 0x400 + 0x200 * s;
    for (int i = 0; i < 0x200; i++) fh[i] = (uint8_t)rnd();
    romfs ? ivfc(fh + 8) : table(fh + 8);
    S->present = R(300) != 0; S->fs_type = romfs ? NX_FS_ROMFS : NX_FS_PFS0; S->hash_type = romfs ? 3 : 2; S->size = total; S->crypt_type = 3;
    if (!R(4)) { S->crypt_type = 4; S->size = R(1000); bk.total = total; S->bktr = R(20) ? &bk : NULL; }
    if (!R(100)) S->sparse = &sp;
    if (!R(100)) S->hash_type = R(6);
    int hurt = R(10);
    if (hurt == 0 || hurt == 1) field(fh + 8, romfs);
    if (hurt == 1) S->size = bk.total = 1ull << 40;   // room for the lie
    nx_sha256(fh, 0x200, a.hdr + 0x280 + 0x20 * s);
    if (hurt == 2 && total) img[rnd() % total] ^= 1 << R(8);
    if (hurt == 3 && total) img[rnd() % (data_off ? data_off : total)] ^= 1 << R(8);
    if (hurt == 4) a.hdr[R(2) ? 0x280 + 0x20 * s + R(32) : 0x400 + 0x200 * s + R(0x200)] ^= 1 << R(8);
    if (hurt == 5 && total) bad_at = rnd() % (R(2) && data_off ? data_off : total);
    b = a;
    int ask = R(300) ? s : (int)R(8) - 2;
    char ea[sizeof last]; *last = 0;
    int ra = old_sec_verify(&a, ask, "game.nsp: the base game"); memcpy(ea, last, sizeof last); *last = 0;
    int rb = nx_sec_verify(&b, ask, "game.nsp: the base game");
    if (!say(ra == rb && !strcmp(ea, last) && !S->check == !b.sec[s].check, "verify", ea, last)) return;
    if (ra) note();
    uint64_t ca, na, cb, nb;
    if (!ra && !S->check) unchecked++;
    if (S->check) {
        const Verify *v = (const Verify *)S->check;   // the old one's: where the header, true or not, puts the data
        empty_data += !v->dsize; short_last += v->dsize % v->bs != 0; many += v->nblocks > 128;
        for (int k = 0; k < 40; k++) {
            uint64_t off = R(3) ? rnd() % (total + 1) : v->doff + (v->nblocks ? rnd() % v->nblocks : 0) * v->bs;
            if (off > total) off = total;
            size_t len = R(4) ? R(R(2) ? 3 * v->bs + 2 : 20) : total - off;
            if (len > total - off) len = total - off;
            uint8_t *buf = malloc(len ? len : 1);   // its own size, so that a sanitizer sees a read past it
            memcpy(buf, img + off, len);
            *last = 0; ra = S->check->read(S->check, &a, s, off, buf, len); memcpy(ea, last, sizeof last);
            *last = 0; rb = b.sec[s].check->read(b.sec[s].check, &b, s, off, buf, len);
            free(buf);
            old_sec_check_count(&a, s, &ca, &na); nx_sec_check_count(&b, s, &cb, &nb);
            if (!say(ra == rb && !strcmp(ea, last) && ca == cb && na == nb, "read", ea, last)) break;
            if (ra) note();
            whole += !ra && ca == na;
        }
        S->check->free(S->check);
        b.sec[s].check->free(b.sec[s].check);
    }
}

// Four threads over one section at once: no block fails, and all are checked
static void threads(void) {
    for (int k = 0; k < 200; k++) {
        static NxNca a; memset(&a, 0, sizeof a); bad_at = ~0ull;
        uint8_t *fh = a.hdr + 0x400; int romfs = k & 1;
        romfs ? ivfc(fh + 8) : table(fh + 8);
        nx_sha256(fh, 0x200, a.hdr + 0x280);
        a.sec[0] = (NxSection){.present = 1, .fs_type = romfs ? NX_FS_ROMFS : NX_FS_PFS0, .hash_type = romfs ? 3 : 2, .crypt_type = 3, .size = total};
        if (nx_sec_verify(&a, 0, "t")) { diffs++; printf("threads: %s\n", last); return; }
        pthread_t t[4]; Job j[4]; int rc = 0;
        for (int i = 0; i < 4; i++) { j[i] = (Job){&a, 0, 0, rnd()}; pthread_create(&t[i], NULL, reader, &j[i]); }
        for (int i = 0; i < 4; i++) { pthread_join(t[i], NULL); rc |= j[i].rc; }
        uint64_t c, n; nx_sec_check_count(&a, 0, &c, &n);
        if (rc || c != n || n != blocks(data_size, data_block)) { diffs++; printf("threads: rc %d, %llu of %llu blocks\n", rc, (unsigned long long)c, (unsigned long long)n); }
        a.sec[0].check->free(a.sec[0].check);
    }
}

int main(int argc, char **argv) {
    int rounds = argc > 1 ? atoi(argv[1]) : 4000;
    for (int i = 0; i < rounds; i++) one();
    threads();
    int missed = !whole + !unchecked + !empty_data + !short_last + !many;
    printf("%d sections: whole %ld, not checked %ld, empty data %ld, short last block %ld, over 128 blocks %ld\n", rounds, whole, unchecked, empty_data, short_last, many);
    for (int i = 0; i < WORDS; i++) { missed += !seen[i]; printf("%8ld  %s\n", seen[i], words[i]); }
    printf("%ld differences, %d states not reached\n", diffs, missed);
    return diffs || missed;
}
