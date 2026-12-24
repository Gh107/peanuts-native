// libnximport: NCZ, an NCA compressed with zstd, the content of an NSZ (a PFS0) or an XCZ (an XCI); nx_internal.h "NCZ". The importer only: the
// run-time reader (engine/peanuts/peanuts_nsp.c) still refuses compressed dumps.
// The layout, as nsz writes it (github.com/nicoboss/nsz, docs/formats.md and nsz/Decompressor.py; MIT), written here from that description:
//   0x0000  the NCA's first 0x4000 bytes as they are (its header, encrypted)
//   0x4000  "NCZSECTN", u64 count, then count entries of 0x40: u64 offset, u64 size (a range of the NCA), u64 crypto type, u64 0, the key (16), the
//           counter (16, its first 8 bytes used). Types 3 (AES-CTR) and 4 (AES-CTR-EX) were decrypted and are encrypted again on the way out with that
//           key and counter (the low 8 bytes are the position >> 4, big-endian); any other type is stored as it was.
//   then    either "NCZBLOCK" (u8 version 2, u8 type 1, u8 0, u8 block size exponent, u32 block count, u64 body size) and a u32 stored size per block,
//           then the blocks (one stored at its full size is raw, a smaller one is a zstd frame); or one zstd stream to the end of the file (solid).
// The body is the NCA from 0x4000 on, decrypted: NCA byte x is body byte x - 0x4000. The ranges follow each other without a gap to the NCA's end; one that
// starts below 0x4000 has its first bytes in the header copy only, and the bytes from 0x4000 to a first range that starts later are plain.
#define _FILE_OFFSET_BITS 64
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "nximport.h"
#include "nx_internal.h"
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

// zstd's decompressor (third_party/zstd/zstddeclib.c, compiled into the importer): the calls used
typedef struct ZSTD_DCtx_s ZSTD_DCtx;
typedef struct ZSTD_inBuffer_s { const void *src; size_t size; size_t pos; } ZSTD_inBuffer;
typedef struct ZSTD_outBuffer_s { void *dst; size_t size; size_t pos; } ZSTD_outBuffer;
ZSTD_DCtx *ZSTD_createDCtx(void);
size_t ZSTD_freeDCtx(ZSTD_DCtx *d);
size_t ZSTD_DCtx_setParameter(ZSTD_DCtx *d, int param, int value);
size_t ZSTD_decompressDCtx(ZSTD_DCtx *d, void *dst, size_t cap, const void *src, size_t n);
size_t ZSTD_decompressStream(ZSTD_DCtx *d, ZSTD_outBuffer *out, ZSTD_inBuffer *in);
unsigned ZSTD_isError(size_t code);
const char *ZSTD_getErrorName(size_t code);
int ZSTD_getErrorCode(size_t code);
enum { ZSTD_d_windowLogMax = 100, ZSTD_error_frameParameter_windowTooLarge = 16 };

enum {
    NCZ_HEAD = 0x4000,
    NCZ_MAXSEC = 0x10000,      // ranges: one per BKTR subsection makes thousands in an update; more is no NCZ of a game
    NCZ_WINLOG = 27,           // a solid stream's zstd window: 128 MiB at most (nsz's levels make 8 MiB to 128 MiB; more would not fit an 8 GB phone's import)
    NCZ_SLOT = 4 << 20,        // the unpack's and the check's unit
    NCZ_RING_BYTES = 64 << 20  // the check's blocks in flight at most
};

// The rules: crates/rt-host/src/nx_ncz.rs, with these structs and the refusals. v: the numbers a refusal's message shows
typedef struct NczRange { uint64_t off, end; uint32_t crypt; int32_t key; uint8_t ctr[8]; } NczRange;   // a range of the NCA; key: its index in keys
typedef struct NczMap {
    NczRange *r; uint8_t (*keys)[16]; NxAes *aes; uint64_t *boff; uint32_t *bst;   // block: each block's offset (from the NCZ's start) and stored size
    uint64_t nca, data;                // the rebuilt NCA's size; where the stream (solid) or the first block (block) begins, from the NCZ's start
    uint32_t nr, nkeys, nblk, bexp;    // nblk 0: solid; bexp: the block size's exponent
} NczMap;
typedef struct NczBlock { uint64_t off; uint32_t i, stored, len, at; } NczBlock;   // at: the position asked for, in the block
enum { NCZ_OK, NCZ_XTS, NCZ_TYPE, NCZ_RANGE, NCZ_GAP, NCZ_NO_BODY, NCZ_LAYOUT, NCZ_BSIZE, NCZ_MISMATCH, NCZ_TABLE_CUT, NCZ_NO_DATA,
       NCZ_BLOCK, NCZ_CUT };
int nx_ncz_ranges(NczMap *m, const uint8_t *tab, uint32_t n, uint64_t v[3]);
int nx_ncz_block_head(NczMap *m, const uint8_t b[0x18], uint64_t size, uint64_t v[3]);
int nx_ncz_blocks(const NczMap *m, uint64_t size, uint64_t v[3]);
size_t nx_ncz_block(const NczMap *m, uint64_t pos, uint64_t len, NczBlock *b);   // pos in the body; how many of len bytes from there block b has
void nx_ncz_encrypt(const NczMap *m, uint64_t off, uint8_t *buf, size_t len);
_Bool nx_ncz_is_plain(const NczMap *m, const uint8_t key[16], const uint8_t ctr[8], uint64_t off, uint64_t len);

struct NxNcz {
    NxStore st;                        // first: the store's callbacks get the NCZ back from it
    int fd; uint64_t at, size;         // the NCZ in its container: the file, where it begins, its size
    char name[0x100], src[1024];       // its entry's name and its container's path (messages)
    NczMap m;
    int tmp; char tmp_path[1200];      // solid, once unpacked: the body in a temporary file (tmp_path: still to delete, where a file cannot go while open)
    uint64_t uid;                      // the block caches' key: a closed NCZ's blocks are never taken for another's
};

static const char *leaf(const char *p) { const char *s = strrchr(p, '/'), *b = strrchr(p, '\\'); if (b && (!s || b > s)) s = b; return s ? s + 1 : p; }
static _Atomic uint64_t next_uid = 1;

// ---------------------------------------------------------------- the tables
static int st_raw(NxStore *s, uint64_t off, void *buf, size_t len);
static int st_plain(NxStore *s, const uint8_t key[16], const uint8_t tmpl[16], uint64_t off, void *buf, size_t len);
static uint64_t st_unit_end(NxStore *s, uint64_t off);

#define ZFAIL(...) do { nx_err(__VA_ARGS__); goto fail; } while (0)

static void refused(const NxNcz *z, int why, const uint64_t v[3]) {
    const char *s = z->src, *n = z->name; unsigned long long a = v[0], b = v[1], c = v[2];
    switch (why) {
    case NCZ_XTS: nx_err("%s: %s has an AES-XTS range, which no game's content uses: the file is damaged", s, n); break;
    case NCZ_TYPE: nx_err("%s: %s has a range of unknown encryption type %llu: the file is damaged", s, n, a); break;
    case NCZ_RANGE: nx_err("%s: %s has a bad range table: the file is damaged", s, n); break;
    case NCZ_GAP: nx_err("%s: %s has a gap or an overlap in its range table at %#llx: the file is damaged", s, n, a); break;
    case NCZ_NO_BODY: nx_err("%s: %s has no compressed bytes: the file is damaged", s, n); break;
    case NCZ_LAYOUT: nx_err("%s: %s uses block layout %llu.%llu, which cannot be read here: compress the game again with nsz", s, n, a, b); break;
    case NCZ_BSIZE: nx_err("%s: %s uses %s blocks, more than this importer reads (16 MiB): compress the game again with a smaller block size", s, n, a > 30 ? "very large" : a > 20 ? "large" : "small"); break;
    case NCZ_MISMATCH: nx_err("%s: %s: its block table does not match its range table: the file is damaged", s, n); break;
    case NCZ_TABLE_CUT: nx_err("%s: %s: its block table is cut off", s, n); break;
    case NCZ_NO_DATA: nx_err("%s: %s is cut off: no compressed data after its tables", s, n); break;
    case NCZ_BLOCK: nx_err("%s: %s: block %llu claims %llu bytes for %llu: the file is damaged", s, n, a, b, c); break;
    default: nx_err("%s: %s is cut off: its blocks need %llu bytes, %llu are there", s, n, a, (unsigned long long)z->size);
    }
}
#define ZCHECK(call) do { int why = (call); if (why) { refused(z, why, v); goto fail; } } while (0)

int nx_ncz_open(NxNcz **out, const NxContainer *c, const NxEntry *e) {
    *out = NULL;
    NxNcz *z = calloc(1, sizeof *z); uint8_t *tab = NULL;
    if (!z) { nx_err("out of memory"); return -1; }
    z->fd = c->fd; z->at = e->off; z->size = e->size; z->tmp = -1; z->uid = atomic_fetch_add(&next_uid, 1);
    snprintf(z->name, sizeof z->name, "%s", e->name); snprintf(z->src, sizeof z->src, "%s", leaf(c->path));
    { struct stat st; if (fstat(z->fd, &st) || (uint64_t)st.st_size < e->off || e->size > (uint64_t)st.st_size - e->off)
        ZFAIL("%s: %s lies outside the file: the file is cut off", z->src, z->name); }
    if (e->size < NCZ_HEAD + 0x10) ZFAIL("%s: %s is too small for a compressed NCA: the file is cut off or damaged", z->src, z->name);
    uint8_t h[0x10]; if (nx_pread_all(z->fd, h, sizeof h, z->at + NCZ_HEAD)) goto fail;
    if (!memcmp(h, "NCZSECT2", 8)) ZFAIL("%s: %s uses a newer NCZ layout (NCZSECT2) that cannot be read here: compress the game again with nsz", z->src, z->name);
    if (memcmp(h, "NCZSECTN", 8)) ZFAIL("%s: %s is not a compressed NCA (no NCZSECTN at 0x4000): the file is damaged", z->src, z->name);
    uint64_t n, v[3] = {0}; NczMap *m = &z->m;
    memcpy(&n, h + 8, 8);
    if (!n || n > NCZ_MAXSEC || NCZ_HEAD + 0x10 + 0x40 * n > e->size) ZFAIL("%s: %s has a bad range table (%llu ranges): the file is damaged", z->src, z->name, (unsigned long long)n);
    if (!(tab = malloc(0x40 * n)) || !(m->r = calloc(n + 1, sizeof *m->r)) || !(m->keys = calloc(n, 16))) ZFAIL("out of memory");
    if (nx_pread_all(z->fd, tab, 0x40 * n, z->at + NCZ_HEAD + 0x10)) goto fail;
    ZCHECK(nx_ncz_ranges(m, tab, (uint32_t)n, v));
    if (m->nkeys && !(m->aes = calloc(m->nkeys, sizeof *m->aes))) ZFAIL("out of memory");
    for (uint32_t k = 0; k < m->nkeys; k++) nx_aes_init(&m->aes[k], m->keys[k]);
    uint8_t b[0x18] = {0}; uint64_t left = e->size - m->data;
    if (nx_pread_all(z->fd, b, left < sizeof b ? (size_t)left : sizeof b, z->at + m->data)) goto fail;
    ZCHECK(nx_ncz_block_head(m, b, e->size, v));
    if (m->nblk) {
        size_t nb = m->nblk;
        if (!(m->bst = malloc(4 * nb)) || !(m->boff = calloc(nb, 8))) ZFAIL("out of memory");
        if (nx_pread_all(z->fd, m->bst, 4 * nb, z->at + m->data - 4 * nb)) goto fail;
        ZCHECK(nx_ncz_blocks(m, e->size, v));
    }
    z->st.size = m->nca; z->st.raw = st_raw; z->st.plain = st_plain; z->st.unit_end = st_unit_end;
    free(tab); *out = z; return 0;
fail:
    free(tab); nx_ncz_close(z); return -1;
}

void nx_ncz_close(NxNcz *z) {
    if (!z) return;
    if (z->tmp >= 0) close(z->tmp);
    if (z->tmp_path[0]) unlink(z->tmp_path);
    free(z->m.r); free(z->m.keys); free(z->m.aes); free(z->m.boff); free(z->m.bst); free(z);
}
NxStore *nx_ncz_store(NxNcz *z) { return &z->st; }
int nx_ncz_solid(const NxNcz *z) { return !z->m.nblk; }
uint64_t nx_ncz_body(const NxNcz *z) { return z->m.nca - NCZ_HEAD; }
int nx_ncz_keys(const NxNcz *z, const uint8_t key[16]) {
    for (uint32_t k = 0; k < z->m.nkeys; k++) if (memcmp(z->m.keys[k], key, 16)) return 0;
    return 1;
}

// ---------------------------------------------------------------- blocks
// A thread's last decompressed block (by NCZ uid and block index) and its scratch; freed when the thread ends (pthread key) or by nx_ncz_thread_done
typedef struct Tc { uint64_t uid; uint32_t blk; uint8_t *out, *in; size_t outcap, incap; ZSTD_DCtx *d; } Tc;
static pthread_key_t tc_key; static pthread_once_t tc_once = PTHREAD_ONCE_INIT;
static void tc_free(void *p) { Tc *t = p; if (!t) return; free(t->out); free(t->in); if (t->d) ZSTD_freeDCtx(t->d); free(t); }
static void tc_init(void) { (void)pthread_key_create(&tc_key, tc_free); }
static Tc *tc_get(void) {
    pthread_once(&tc_once, tc_init);
    Tc *t = pthread_getspecific(tc_key);
    if (!t && (t = calloc(1, sizeof *t))) { t->blk = UINT32_MAX; if (pthread_setspecific(tc_key, t)) { free(t); t = NULL; } }
    if (!t) nx_err("out of memory");
    return t;
}
void nx_ncz_thread_done(void) {
    pthread_once(&tc_once, tc_init);
    Tc *t = pthread_getspecific(tc_key);
    if (t) { pthread_setspecific(tc_key, NULL); tc_free(t); }
}

// block b decompressed into dst (b->len bytes), with the caller's scratch for its stored bytes and its context
static int blk_decode(const NxNcz *z, const NczBlock *b, uint8_t *dst, uint8_t **in, size_t *incap, ZSTD_DCtx **d) {
    uint32_t want = b->len, st = b->stored;
    if (st == want) return nx_pread_all(z->fd, dst, want, z->at + b->off);   // stored as it was: compressing it saved nothing
    if (*incap < st) { uint8_t *ni = realloc(*in, st); if (!ni) { nx_err("out of memory"); return -1; } *in = ni; *incap = st; }
    if (nx_pread_all(z->fd, *in, st, z->at + b->off)) return -1;
    if (!*d && !(*d = ZSTD_createDCtx())) { nx_err("out of memory"); return -1; }
    size_t r = ZSTD_decompressDCtx(*d, dst, want, *in, st);
    if (ZSTD_isError(r) || r != want) {
        nx_err("%s: %s: block %u does not decompress (%s): the file is damaged", z->src, z->name, b->i, ZSTD_isError(r) ? ZSTD_getErrorName(r) : "too short");
        return -1;
    }
    return 0;
}

// the body's bytes [p, p + len)
static int body_read(NxNcz *z, uint64_t p, uint8_t *buf, size_t len) {
    if (z->tmp >= 0) return nx_pread_all(z->tmp, buf, len, p);   // solid, unpacked
    if (!z->m.nblk) { nx_err("%s: %s is read before it was unpacked", z->src, z->name); return -1; }
    Tc *t = tc_get(); if (!t) return -1;
    while (len) {
        NczBlock b; size_t k = nx_ncz_block(&z->m, p, len, &b);
        if (k == b.len) { if (blk_decode(z, &b, buf, &t->in, &t->incap, &t->d)) return -1; }   // a whole block: straight into the caller's buffer
        else {
            if (t->uid != z->uid || t->blk != b.i) {
                if (t->outcap < b.len) { uint8_t *no = realloc(t->out, b.len); if (!no) { nx_err("out of memory"); return -1; } t->out = no; t->outcap = b.len; }
                t->blk = UINT32_MAX;
                if (blk_decode(z, &b, t->out, &t->in, &t->incap, &t->d)) return -1;
                t->uid = z->uid; t->blk = b.i;
            }
            memcpy(buf, t->out + b.at, k);
        }
        buf += k; p += k; len -= k;
    }
    return 0;
}

// ---------------------------------------------------------------- the store
static int st_raw(NxStore *s, uint64_t off, void *vbuf, size_t len) {
    NxNcz *z = (NxNcz *)s; uint8_t *buf = vbuf;
    if (off > z->m.nca || len > z->m.nca - off) { nx_err("%s: read past the end of %s (%#llx + %zu)", z->src, z->name, (unsigned long long)off, len); return -1; }
    if (off < NCZ_HEAD) {   // the header copy
        size_t k = len; if (k > NCZ_HEAD - off) k = (size_t)(NCZ_HEAD - off);
        if (nx_pread_all(z->fd, buf, k, z->at + off)) return -1;
        buf += k; off += k; len -= k;
    }
    if (!len) return 0;
    if (body_read(z, off - NCZ_HEAD, buf, len)) return -1;
    nx_ncz_encrypt(&z->m, off, buf, len);
    return 0;
}
// the decrypted bytes the reader wants, when the range lies in one of the NCZ's ranges with this key and counter: its body bytes are those already
static int st_plain(NxStore *s, const uint8_t key[16], const uint8_t tmpl[16], uint64_t off, void *buf, size_t len) {
    NxNcz *z = (NxNcz *)s;
    if (!nx_ncz_is_plain(&z->m, key, tmpl, off, len)) return 0;
    return body_read(z, off - NCZ_HEAD, buf, len) ? -1 : 1;
}
static uint64_t st_unit_end(NxStore *s, uint64_t off) {
    const NczMap *m = &((NxNcz *)s)->m;
    if (!m->nblk || off <= NCZ_HEAD || off >= m->nca) return off;
    uint64_t in = (1ull << m->bexp) - 1, e = NCZ_HEAD + ((off - NCZ_HEAD + in) & ~in);
    return e < m->nca ? e : m->nca;
}

// ---------------------------------------------------------------- unpacking (solid) and checking (block)
static int stopped(void) { if (atomic_load(&nx_stop)) { nx_err("the import was stopped"); return 1; } return 0; }

// Solid: the calling thread decompresses each slot of the body and writes it to the temporary file; a second thread encrypts it again and hashes it, in order
typedef struct UnSlot { uint8_t *buf; size_t len; uint64_t p; int full; } UnSlot;
enum { UN_SLOTS = 4 };
typedef struct Un {
    NxNcz *z; NxSha256 h; pthread_mutex_t mu; pthread_cond_t cv; UnSlot slot[UN_SLOTS];
    uint64_t put, got; int end;   // slots filled by the decompressor / hashed; end: no more slots
} Un;
static void *un_hasher(void *arg) {
    Un *u = arg;
    pthread_mutex_lock(&u->mu);
    for (;;) {
        while (u->got == u->put && !u->end) pthread_cond_wait(&u->cv, &u->mu);
        if (u->got == u->put) break;
        UnSlot *s = &u->slot[u->got % UN_SLOTS];
        pthread_mutex_unlock(&u->mu);
        nx_ncz_encrypt(&u->z->m, NCZ_HEAD + s->p, s->buf, s->len);
        nx_sha256_update(&u->h, s->buf, s->len);
        pthread_mutex_lock(&u->mu);
        u->got++; pthread_cond_broadcast(&u->cv);
    }
    pthread_mutex_unlock(&u->mu);
    return NULL;
}

#ifdef NX_TEST_HOOKS
static int t_unlinked_refuses;
void nx_ncz_test_unlinked_refuses(int on) { t_unlinked_refuses = on; }
#endif
// A write to the body file just unlinked: 1 when it goes through. Android's FUSE for shared storage on some phones refuses every write to a file unlinked while open
// (ENOENT at the first write: a Retroid Pocket 5 on Android 13, issue #829, where every solid .nsz stopped the import at once)
static int unlinked_writes(int fd) {
#ifdef NX_TEST_HOOKS
    if (t_unlinked_refuses) { errno = ENOENT; return 0; }
#endif
    for (;;) {
        ssize_t k = pwrite(fd, "", 1, 0);   // the body's first byte, written over by the body
        if (k == 1) return 1;
        if (k < 0 && errno == EINTR) continue;
        return 0;
    }
}

static int unpack(NxNcz *z, const char *tmp_dir, uint8_t sha[32], void (*tick)(void *, uint64_t), void *user) {
    Un *u = calloc(1, sizeof *u); uint8_t *in = NULL; ZSTD_DCtx *d = NULL; int rc = -1, up = 0, fd = -1; pthread_t th;
    if (!u) { nx_err("out of memory"); return -1; }
    pthread_mutex_init(&u->mu, NULL); pthread_cond_init(&u->cv, NULL); u->z = z;
    for (int i = 0; i < UN_SLOTS; i++) if (!(u->slot[i].buf = malloc(NCZ_SLOT))) ZFAIL("out of memory");
    if (!(in = malloc(1 << 20)) || !(d = ZSTD_createDCtx())) ZFAIL("out of memory");
    if (ZSTD_isError(ZSTD_DCtx_setParameter(d, ZSTD_d_windowLogMax, NCZ_WINLOG))) ZFAIL("zstd: cannot set the window limit");
    if (tmp_dir) {   // (none: only hashed, nximport_cli check)
        if (nx_mkdir(tmp_dir, 0700) && errno != EEXIST) ZFAIL("cannot make the folder for unpacking %s: %s: %s", z->src, tmp_dir, strerror(errno));
        snprintf(z->tmp_path, sizeof z->tmp_path, "%s/%.40s.body", tmp_dir, z->name);
        if ((fd = open(z->tmp_path, O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC, 0600)) < 0) { z->tmp_path[0] = 0; ZFAIL("cannot unpack %s into %s: %s", z->src, tmp_dir, strerror(errno)); }
#ifndef _WIN32
        // gone from the folder already: its space comes back when it is closed, even if the app is killed. Where a file unlinked while open cannot be written
        // (unlinked_writes), it is made again and keeps its name: nx_ncz_close deletes it, and the app the folder an import it did not live to finish left
        if (!unlink(z->tmp_path)) {
            if (unlinked_writes(fd)) z->tmp_path[0] = 0;
            else {
                close(fd);
                if ((fd = open(z->tmp_path, O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC, 0600)) < 0) { z->tmp_path[0] = 0; ZFAIL("cannot unpack %s into %s: %s", z->src, tmp_dir, strerror(errno)); }
            }
        }
#endif
    }
    // the NCA's first bytes, then the body
    { uint8_t *hb = u->slot[0].buf; if (nx_pread_all(z->fd, hb, NCZ_HEAD, z->at)) goto fail; nx_sha256_init(&u->h); nx_sha256_update(&u->h, hb, NCZ_HEAD); }
    if (pthread_create(&th, NULL, un_hasher, u)) ZFAIL("cannot create a thread: %s", strerror(errno));
    up = 1;
    uint64_t src = z->at + z->m.data, src_end = z->at + z->size, body = nx_ncz_body(z), done = 0; size_t last = 1;
    ZSTD_inBuffer ib = { in, 0, 0 };
    while (done < body) {
        if (stopped()) goto fail;
        pthread_mutex_lock(&u->mu);
        while (u->put - u->got == UN_SLOTS) pthread_cond_wait(&u->cv, &u->mu);
        UnSlot *s = &u->slot[u->put % UN_SLOTS];
        pthread_mutex_unlock(&u->mu);
        ZSTD_outBuffer ob = { s->buf, body - done < NCZ_SLOT ? (size_t)(body - done) : NCZ_SLOT, 0 };
        while (ob.pos < ob.size) {
            if (ib.pos == ib.size) {
                if (src == src_end) break;
                size_t k = src_end - src < (1u << 20) ? (size_t)(src_end - src) : (1u << 20);
                if (nx_pread_all(z->fd, in, k, src)) goto fail;
                src += k; ib.size = k; ib.pos = 0;
            }
            size_t r = ZSTD_decompressStream(d, &ob, &ib);
            if (ZSTD_isError(r)) {
                if (ZSTD_getErrorCode(r) == ZSTD_error_frameParameter_windowTooLarge)
                    ZFAIL("%s: %s was compressed with a zstd window larger than 128 MiB, more than an import can hold: compress the game again with nsz's default level", z->src, z->name);
                ZFAIL("%s: %s does not decompress (%s at %llu of %llu bytes): the file is damaged", z->src, z->name, ZSTD_getErrorName(r), (unsigned long long)(done + ob.pos), (unsigned long long)body);
            }
            last = r;
        }
        if (ob.pos < ob.size) ZFAIL("%s is cut off: %s ends after %llu of its %llu bytes", z->src, z->name, (unsigned long long)(done + ob.pos), (unsigned long long)body);
        s->p = done; s->len = ob.pos;
        for (size_t w = 0; fd >= 0 && w < ob.pos; ) {
            ssize_t k = pwrite(fd, s->buf + w, ob.pos - w, (off_t)(done + w));
            if (k < 0) { if (errno == EINTR) continue; ZFAIL("unpacking %s: cannot write into %s: %s", z->src, tmp_dir, strerror(errno)); }
            w += (size_t)k;
        }
        done += ob.pos;
        pthread_mutex_lock(&u->mu); u->put++; pthread_cond_broadcast(&u->cv); pthread_mutex_unlock(&u->mu);
        if (tick) tick(user, ob.pos);
    }
    // the stream must end here: a frame not finished is a cut-off file, more bytes out of it a damaged one
    if (last) {
        uint8_t one; ZSTD_outBuffer ob = { &one, 1, 0 };
        for (;;) {
            if (ib.pos == ib.size) {
                if (src == src_end) ZFAIL("%s is cut off: %s's compressed data ends early", z->src, z->name);
                size_t k = src_end - src < (1u << 20) ? (size_t)(src_end - src) : (1u << 20);
                if (nx_pread_all(z->fd, in, k, src)) goto fail;
                src += k; ib.size = k; ib.pos = 0;
            }
            size_t r = ZSTD_decompressStream(d, &ob, &ib);
            if (ZSTD_isError(r)) ZFAIL("%s: %s does not decompress at its end (%s): the file is damaged", z->src, z->name, ZSTD_getErrorName(r));
            if (ob.pos) ZFAIL("%s: %s holds more data than its range table says: the file is damaged", z->src, z->name);
            if (!r) break;
        }
    }
    pthread_mutex_lock(&u->mu); u->end = 1; pthread_cond_broadcast(&u->cv); pthread_mutex_unlock(&u->mu);
    pthread_join(th, NULL); up = 0;
    nx_sha256_final(&u->h, sha);
    z->tmp = fd; fd = -1; rc = 0;
fail:
    if (up) { pthread_mutex_lock(&u->mu); u->end = 1; pthread_cond_broadcast(&u->cv); pthread_mutex_unlock(&u->mu); pthread_join(th, NULL); }   // it hashes what was put, then ends
    if (fd >= 0) close(fd);
    if (rc && z->tmp_path[0]) { unlink(z->tmp_path); z->tmp_path[0] = 0; }
    for (int i = 0; i < UN_SLOTS; i++) free(u->slot[i].buf);
    pthread_mutex_destroy(&u->mu); pthread_cond_destroy(&u->cv); free(u); free(in); if (d) ZSTD_freeDCtx(d);
    return rc;
}

// Block: worker threads decompress groups of consecutive blocks into a ring; the calling thread encrypts each group again and hashes it, in order
typedef struct BkSlot { uint8_t *buf; size_t len; int state, rc; char err[512]; } BkSlot;   // state 0 free, 1 being read, 2 read
typedef struct Bk {
    NxNcz *z; pthread_mutex_t mu; pthread_cond_t cv_w, cv_m;
    BkSlot *slot; uint64_t gbytes; uint32_t nslot, ngrp, claim, done; int stop;   // gbytes: a group's, the last one's fewer
} Bk;
static void *bk_worker(void *arg) {
    Bk *b = arg; uint8_t *in = NULL; size_t incap = 0; ZSTD_DCtx *d = NULL;
    pthread_mutex_lock(&b->mu);
    for (;;) {
        while (!b->stop && (b->claim == b->ngrp || b->claim - b->done == b->nslot)) pthread_cond_wait(&b->cv_w, &b->mu);
        if (b->stop || b->claim == b->ngrp) break;
        uint32_t g = b->claim++; BkSlot *s = &b->slot[g % b->nslot]; s->state = 1;
        pthread_mutex_unlock(&b->mu);
        uint64_t p = g * b->gbytes, left = nx_ncz_body(b->z) - p; size_t at = 0, k; s->rc = 0;
        if (left > b->gbytes) left = b->gbytes;
        for (; at < left && !s->rc; at += k) {
            NczBlock bl; k = nx_ncz_block(&b->z->m, p + at, left - at, &bl);
            if (blk_decode(b->z, &bl, s->buf + at, &in, &incap, &d)) { s->rc = -1; snprintf(s->err, sizeof s->err, "%s", nximport_last_error()); }
        }
        s->len = at;
        pthread_mutex_lock(&b->mu);
        s->state = 2; pthread_cond_broadcast(&b->cv_m);
    }
    pthread_mutex_unlock(&b->mu);
    free(in); if (d) ZSTD_freeDCtx(d);
    return NULL;
}

int nx_threads(void);   // nximport.c: the writer's reader threads
static int check_blocks(NxNcz *z, uint8_t sha[32], void (*tick)(void *, uint64_t), void *user) {
    Bk b; memset(&b, 0, sizeof b); b.z = z; int rc = -1, nth = 0, want = nx_threads(); pthread_t *th = NULL; NxSha256 h;
    pthread_mutex_init(&b.mu, NULL); pthread_cond_init(&b.cv_w, NULL); pthread_cond_init(&b.cv_m, NULL);
    uint64_t bsize = 1ull << z->m.bexp, gbytes = bsize > NCZ_SLOT ? bsize : NCZ_SLOT;
    b.gbytes = gbytes; b.ngrp = (uint32_t)((nx_ncz_body(z) + gbytes - 1) / gbytes);
    b.nslot = (uint32_t)(2 * want); if (b.nslot * gbytes > NCZ_RING_BYTES) b.nslot = (uint32_t)(NCZ_RING_BYTES / gbytes); if (b.nslot < 2) b.nslot = 2;
    if (want > (int)b.nslot) want = (int)b.nslot;
    if (!(b.slot = calloc(b.nslot, sizeof *b.slot)) || !(th = calloc((size_t)want, sizeof *th))) ZFAIL("out of memory");
    for (uint32_t i = 0; i < b.nslot; i++) if (!(b.slot[i].buf = malloc((size_t)gbytes))) ZFAIL("out of memory");
    { uint8_t *hb = b.slot[0].buf; if (nx_pread_all(z->fd, hb, NCZ_HEAD, z->at)) goto fail; nx_sha256_init(&h); nx_sha256_update(&h, hb, NCZ_HEAD); }
    for (int i = 0; i < want; i++) { if (pthread_create(&th[i], NULL, bk_worker, &b)) break; nth++; }
    if (!nth) ZFAIL("cannot create a thread: %s", strerror(errno));
    pthread_mutex_lock(&b.mu);
    for (uint32_t g = 0; g < b.ngrp; g++) {
        BkSlot *s = &b.slot[g % b.nslot];
        while (!(g < b.claim && s->state == 2)) pthread_cond_wait(&b.cv_m, &b.mu);
        pthread_mutex_unlock(&b.mu);
        if (s->rc) { nx_err("%s", s->err); pthread_mutex_lock(&b.mu); break; }
        if (stopped()) { pthread_mutex_lock(&b.mu); break; }
        nx_ncz_encrypt(&z->m, NCZ_HEAD + (uint64_t)g * gbytes, s->buf, s->len);
        nx_sha256_update(&h, s->buf, s->len);
        if (tick) tick(user, s->len);
        pthread_mutex_lock(&b.mu);
        s->state = 0; b.done++; pthread_cond_broadcast(&b.cv_w);
    }
    if (b.done == b.ngrp) rc = 0;
    b.stop = 1; pthread_cond_broadcast(&b.cv_w);
    pthread_mutex_unlock(&b.mu);
    for (int i = 0; i < nth; i++) pthread_join(th[i], NULL);
    if (!rc) nx_sha256_final(&h, sha);
fail:
    if (b.slot) for (uint32_t i = 0; i < b.nslot; i++) free(b.slot[i].buf);
    free(b.slot); free(th);
    pthread_mutex_destroy(&b.mu); pthread_cond_destroy(&b.cv_w); pthread_cond_destroy(&b.cv_m);
    return rc;
}

int nx_ncz_prepare(NxNcz *z, const char *tmp_dir, uint8_t sha[32], void (*tick)(void *, uint64_t), void *user) {
    if (!z->m.nblk) {
        if (z->tmp >= 0) { nx_err("%s: %s is unpacked already", z->src, z->name); return -1; }
        return unpack(z, tmp_dir, sha, tick, user);
    }
    return check_blocks(z, sha, tick, user);
}
