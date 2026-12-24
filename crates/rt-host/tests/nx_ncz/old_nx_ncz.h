// The rules of nx_ncz.c before crates/rt-host/src/nx_ncz.rs, for compare.c: as they were, without comments, reading a file in memory. A refusal's text goes
// into old_msg and its number is returned.
enum { OK, SMALL, NEWER, NO_MAGIC, COUNT, XTS, TYPE, WRAPS, GAP, NO_BODY, LAYOUT, BSIZE, MISMATCH, TABLE_CUT, NO_DATA, BLOCK, CUT, REFUSALS };
enum { OLD_HEAD = 0x4000, OLD_MAXSEC = 0x10000, OLD_BEXP_MIN = 9, OLD_BEXP_MAX = 24 };

typedef struct Rng { uint64_t off, end; uint32_t crypt; int key; uint8_t ctr[8]; } Rng;
typedef struct Old {
    uint64_t nca;
    Rng *r; uint32_t nr;
    uint8_t (*keys)[16]; NxAes *aes; int nkeys;
    int solid; uint64_t data;
    uint32_t bexp, nblk; uint64_t bsize; uint64_t *boff; uint32_t *bst;
} Old;

static uint64_t u64le(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }
static uint32_t u32le(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }

static const Rng *find_rng(const Old *z, uint64_t off) {
    uint32_t lo = 0, hi = z->nr;
    while (lo < hi) { uint32_t m = (lo + hi) / 2; if (z->r[m].end <= off) lo = m + 1; else hi = m; }
    return lo < z->nr && z->r[lo].off <= off ? &z->r[lo] : NULL;
}

static uint64_t blk_len(const Old *z, uint32_t i) { return i + 1 < z->nblk ? z->bsize : (z->nca - OLD_HEAD) - (uint64_t)(z->nblk - 1) * z->bsize; }

static char old_msg[512];
#define REFUSE(code, ...) do { snprintf(old_msg, sizeof old_msg, __VA_ARGS__); return code; } while (0)
static int old_open(Old *z, const char *src, const char *name, const uint8_t *f, uint64_t size) {
    old_msg[0] = 0;
    if (size < OLD_HEAD + 0x10) REFUSE(SMALL, "%s: %s is too small for a compressed NCA: the file is cut off or damaged", src, name);
    const uint8_t *h = f + OLD_HEAD;
    if (!memcmp(h, "NCZSECT2", 8)) REFUSE(NEWER, "%s: %s uses a newer NCZ layout (NCZSECT2) that cannot be read here: compress the game again with nsz", src, name);
    if (memcmp(h, "NCZSECTN", 8)) REFUSE(NO_MAGIC, "%s: %s is not a compressed NCA (no NCZSECTN at 0x4000): the file is damaged", src, name);
    uint64_t n = u64le(h + 8);
    if (!n || n > OLD_MAXSEC || OLD_HEAD + 0x10 + 0x40 * n > size) REFUSE(COUNT, "%s: %s has a bad range table (%llu ranges): the file is damaged", src, name, (unsigned long long)n);
    z->r = calloc((size_t)n + 1, sizeof *z->r); z->keys = calloc((size_t)n, 16);
    const uint8_t *tab = h + 0x10;
    for (uint64_t i = 0; i < n; i++) {
        const uint8_t *t = tab + 0x40 * i; uint64_t off = u64le(t), len = u64le(t + 8), type = u64le(t + 0x10);
        if (type == 2) REFUSE(XTS, "%s: %s has an AES-XTS range, which no game's content uses: the file is damaged", src, name);
        if (type == 0 || type > 6) REFUSE(TYPE, "%s: %s has a range of unknown encryption type %llu: the file is damaged", src, name, (unsigned long long)type);
        if (!len) continue;
        if (off > UINT64_MAX - len) REFUSE(WRAPS, "%s: %s has a bad range table: the file is damaged", src, name);
        if (!z->nr && off > OLD_HEAD) { Rng *g = &z->r[z->nr++]; g->off = OLD_HEAD; g->end = off; g->crypt = 1; }
        if (z->nr && z->r[z->nr - 1].end != off) REFUSE(GAP, "%s: %s has a gap or an overlap in its range table at %#llx: the file is damaged", src, name, (unsigned long long)off);
        if (z->nr == n + 1) REFUSE(WRAPS, "%s: %s has a bad range table: the file is damaged", src, name);
        Rng *g = &z->r[z->nr++]; g->off = off; g->end = off + len; g->crypt = (uint32_t)type; memcpy(g->ctr, t + 0x30, 8); g->key = -1;
        if (type == 3 || type == 4) {
            int k = 0; while (k < z->nkeys && memcmp(z->keys[k], t + 0x20, 16)) k++;
            if (k == z->nkeys) memcpy(z->keys[z->nkeys++], t + 0x20, 16);
            g->key = k;
        }
    }
    if (!z->nr || z->r[z->nr - 1].end <= OLD_HEAD) REFUSE(NO_BODY, "%s: %s has no compressed bytes: the file is damaged", src, name);
    z->nca = z->r[z->nr - 1].end;
    z->aes = calloc((size_t)z->nkeys + 1, sizeof *z->aes);
    for (int k = 0; k < z->nkeys; k++) nx_aes_init(&z->aes[k], z->keys[k]);
    uint64_t p = OLD_HEAD + 0x10 + 0x40 * n; uint8_t b[0x18] = {0};
    if (p + 8 <= size) memcpy(b, f + p, 8);
    if (p + 8 <= size && !memcmp(b, "NCZBLOCK", 8)) {
        if (p + 0x18 > size) REFUSE(TABLE_CUT, "%s: %s: its block table is cut off", src, name);
        memcpy(b, f + p, 0x18);
        uint32_t ver = b[8], type = b[9], bexp = b[11], nblk = u32le(b + 12); uint64_t body = u64le(b + 16);
        if (ver != 2 || type != 1) REFUSE(LAYOUT, "%s: %s uses block layout %u.%u, which cannot be read here: compress the game again with nsz", src, name, ver, type);
        if (bexp < OLD_BEXP_MIN || bexp > OLD_BEXP_MAX) REFUSE(BSIZE, "%s: %s uses %s blocks, more than this importer reads (16 MiB): compress the game again with a smaller block size", src, name, bexp > 30 ? "very large" : bexp > 20 ? "large" : "small");
        z->bexp = bexp; z->bsize = 1ull << bexp; z->nblk = nblk;
        if (body != z->nca - OLD_HEAD || nblk != body / z->bsize + (body % z->bsize != 0)) REFUSE(MISMATCH, "%s: %s: its block table does not match its range table: the file is damaged", src, name);
        uint64_t t0 = p + 0x18;
        if (t0 + 4ull * nblk > size) REFUSE(TABLE_CUT, "%s: %s: its block table is cut off", src, name);
        z->bst = malloc(4ull * nblk + 4); z->boff = malloc(8ull * nblk + 8);
        memcpy(z->bst, f + t0, 4ull * nblk);
        uint64_t at = t0 + 4ull * nblk;
        for (uint32_t i = 0; i < nblk; i++) {
            uint32_t st = u32le((const uint8_t *)&z->bst[i]); uint64_t want = blk_len(z, i);
            if (!st || st > want) REFUSE(BLOCK, "%s: %s: block %u claims %u bytes for %llu: the file is damaged", src, name, i, st, (unsigned long long)want);
            z->bst[i] = st; z->boff[i] = at; at += st;
        }
        if (at > size) REFUSE(CUT, "%s: %s is cut off: its blocks need %llu bytes, %llu are there", src, name, (unsigned long long)at, (unsigned long long)size);
        z->data = t0 + 4ull * nblk;
    } else {
        if (p >= size) REFUSE(NO_DATA, "%s: %s is cut off: no compressed data after its tables", src, name);
        z->solid = 1; z->data = p;
    }
    return OK;
}

static void ctr_xor(const NxAes *a, const uint8_t c8[8], uint64_t off, uint8_t *p, size_t n) {
    uint8_t ctr[16]; size_t in = (size_t)(off & 15);
    memcpy(ctr, c8, 8); uint64_t b = off >> 4; for (int j = 0; j < 8; j++) { ctr[15 - j] = (uint8_t)b; b >>= 8; }
    if (in) {
        uint8_t ks[16] = {0}; nx_aes_ctr(a, ctr, ks, ks, 16);
        size_t h = 16 - in < n ? 16 - in : n;
        for (size_t i = 0; i < h; i++) p[i] ^= ks[in + i];
        p += h; n -= h;
    }
    if (n) nx_aes_ctr(a, ctr, p, p, n);
}
static void encrypt_again(const Old *z, uint64_t off, uint8_t *buf, size_t len) {
    const Rng *r = find_rng(z, off);
    while (len && r && r < z->r + z->nr) {
        size_t k = len; if (off + k > r->end) k = (size_t)(r->end - off);
        if (r->crypt == 3 || r->crypt == 4) ctr_xor(&z->aes[r->key], r->ctr, off, buf, k);
        buf += k; off += k; len -= k; r++;
    }
}
static int old_is_plain(const Old *z, const uint8_t key[16], const uint8_t *tmpl, uint64_t off, uint64_t len) {
    if (off < OLD_HEAD || off > z->nca || len > z->nca - off) return 0;
    const Rng *r = find_rng(z, off);
    if (!r || (r->crypt != 3 && r->crypt != 4) || len > r->end - off || memcmp(r->ctr, tmpl, 8) || memcmp(z->keys[r->key], key, 16)) return 0;
    return 1;
}
static uint64_t old_unit_end(const Old *z, uint64_t off) {
    if (z->solid || off <= OLD_HEAD || off >= z->nca) return off;
    uint64_t p = off - OLD_HEAD, e = ((p + z->bsize - 1) >> z->bexp) << z->bexp;
    return e >= z->nca - OLD_HEAD ? z->nca : OLD_HEAD + e;
}
