// libnximport: a section's bytes checked against the hash layers of its NCA while the importer reads them (nx_sec_verify, nx_internal.h). The importer
// only: the run-time reader (the host's copy of nx_nca.c) never sets a check, and this file is not among its sources (app/host/CMakeLists.txt NSP_C).
// Before this check a plain NCA's bytes were never compared with anything (an NCZ's are: nx_ncz.c rebuilds and hashes it whole), so a damaged or cut dump
// became a .nup with garbled files, and the build stopped later with a raw error (GitHub issue #561: Pokémon Legends: Z-A's data.trpfs, its index garbled).
// The formats and the checks themselves are in crates/rt-host/src/nx_verify.rs; here are the memory, the reads and the words of the errors.
// The hashes cover the bytes as they are stored, so the check sits below the decompression, in nx_sec_read_raw: the hash levels are read
// and checked here once, and the data level as the writer reads it, every block once.
// The cost on a phone is CPU only: the writer reads every byte anyway, and a read that covers a block only in part reads the rest of that block (from the
// page cache, as a rule: its neighbour was just read).
#define _FILE_OFFSET_BITS 64
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "nximport.h"
#include "nx_internal.h"
#include <stdarg.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// ---- nx_verify.rs: its answers, structs and functions
enum { NXV_OK, NXV_UNKNOWN, NXV_BAD_HEADER, NXV_NO_BASE, NXV_OUTSIDE, NXV_HUGE, NXV_TABLE_OUTSIDE, NXV_MISMATCH, NXV_PART };
typedef struct NxvLevel { uint64_t off, size, blocks; uint32_t block; } NxvLevel;
typedef struct NxvLayers { uint8_t master[32]; NxvLevel hash[5], data; int levels, pad, bad; } NxvLayers;
typedef struct NxvBlock { uint64_t off; size_t len; } NxvBlock;
int nx_verify_layers(const uint8_t *hdr, int sec, int hash_type, int sparse, const uint64_t *size, NxvLayers *l);
int nx_verify_level(const NxvLevel *v, const uint8_t *data, const uint8_t *above);
int nx_verify_read(const NxvLayers *l, const uint8_t *hash, _Atomic uint64_t *done, uint64_t off, const uint8_t *buf, size_t len, NxvBlock *at);

typedef struct Verify {
    NxCheck k;
    NxvLayers l;
    uint8_t *hash;           // the last hash level: one SHA-256 per block of the data level
    _Atomic uint64_t *done;  // a bit per block: checked
    const char *part;        // "RomFS" or "ExeFS", for the messages
    char what[320];          // "<file>: the update v131072"
} Verify;

// "<what> is damaged: <why>" as the error (the app's card names the file from it: dev.peanuts.build.Compressed.failure). Always -1
static int damaged(const char *what, const char *fmt, ...) __attribute__((format(printf, 2, 3)));
static int damaged(const char *what, const char *fmt, ...) {
    char why[384]; va_list ap; va_start(ap, fmt); vsnprintf(why, sizeof why, fmt, ap); va_end(ap);
    nx_err("%s is damaged: %s", what, why);
    return -1;
}

// The blocks of the data level that [off, off + len) touches, each checked once: from buf when the read holds the whole block, else read whole first
static int v_read(NxCheck *k, NxNca *n, int s, uint64_t off, const uint8_t *buf, size_t len) {
    Verify *v = (Verify *)k;
    NxvBlock b;
    uint8_t *tmp = NULL;
    int r;
    while ((r = nx_verify_read(&v->l, v->hash, v->done, off, buf, len, &b)) == NXV_PART) {   // at most twice: the first block and the last
        if (!tmp && !(tmp = malloc(v->l.data.block))) {
            nx_err("out of memory");
            return -1;
        }
        if (nx_sec_read_unchecked(n, s, b.off, tmp, b.len)) {
            char why[256];
            snprintf(why, sizeof why, "%s", nximport_last_error());
            free(tmp);
            return damaged(v->what, "its %s cannot be read at %#llx (%s)", v->part, (unsigned long long)b.off, why);
        }
        r = nx_verify_read(&v->l, v->hash, v->done, b.off, tmp, b.len, &b);
        if (r) break;
    }
    free(tmp);
    return r ? damaged(v->what, "the bytes at %#llx of its %s do not match their checksum", (unsigned long long)b.off, v->part) : 0;
}

static void v_free(NxCheck *k) { Verify *v = (Verify *)k; if (!v) return; free(v->hash); free((void *)v->done); free(v); }

// a level's bytes (the check's own read, not checked again) into a new buffer, or -1 naming the file
static uint8_t *level_read(NxNca *n, int s, const Verify *v, uint64_t off, uint64_t size, int level) {
    uint8_t *b = malloc(size ? (size_t)size : 1);
    if (!b) { nx_err("out of memory"); return NULL; }
    if (nx_sec_read_unchecked(n, s, off, b, (size_t)size)) {
        char why[256]; snprintf(why, sizeof why, "%s", nximport_last_error());
        damaged(v->what, "hash level %d of its %s cannot be read (%s)", level, v->part, why); free(b); return NULL;
    }
    return b;
}

// nx_verify_layers' answer as nx_sec_verify's: 0 for a layout that is not checked, else -1 with the reason
static int layers_error(int r, const Verify *v, const NxNca *n, int s, const char *what) {
    int bad = v->l.bad;
    switch (r) {
    case NXV_BAD_HEADER: return damaged(what, "the header of its %s does not match its checksum", v->part);
    case NXV_NO_BASE:
        nx_err("%s: patch section %d has no base yet (nx_nca_set_base first)", n->id, s);
        return -1;
    case NXV_OUTSIDE: return damaged(what, "level %d of its %s lies outside it", bad + 1, v->part);
    case NXV_HUGE: return damaged(what, "hash level %d of its %s is %llu bytes", bad + 1, v->part, (unsigned long long)v->l.hash[bad].size);
    case NXV_TABLE_OUTSIDE: return damaged(what, "the hash table of its %s lies outside it", v->part);
    default: return 0;
    }
}

// The hash levels from the first down, each read and checked against the one before; the last stays in v->hash
static int check_levels(Verify *v, NxNca *n, int s, const char *what) {
    const NxvLayers *l = &v->l;
    unsigned long long hashes = 1;   // the master hash: the first level's one block
    for (int i = 0; i < l->levels; i++) {
        uint8_t *lv = level_read(n, s, v, l->hash[i].off, l->hash[i].size, i + 1);
        if (!lv)
            return -1;
        int bad = l->hash[i].blocks > hashes || nx_verify_level(&l->hash[i], lv, i ? v->hash : l->master);
        free(v->hash);
        v->hash = lv;
        if (l->hash[i].blocks > hashes)
            return damaged(v->what, "level %d of its %s has %llu blocks and only %llu checksums", i + 1, v->part, (unsigned long long)l->hash[i].blocks, hashes);
        if (bad && l->levels == 1)
            return damaged(what, "the hash table of its %s does not match its checksum", v->part);
        if (bad)
            return damaged(v->what, "hash level %d of its %s does not match its checksum", i + 1, v->part);
        hashes = l->hash[i].size / 32;
    }
    if (l->data.blocks <= hashes) return 0;
    return damaged(what, "the data of its %s has %llu blocks and only %llu checksums", v->part, (unsigned long long)l->data.blocks, hashes);
}

int nx_sec_verify(NxNca *n, int s, const char *what) {
    if (s < 0 || s > 3 || !n->sec[s].present) { nx_err("%s: no section %d", n->id, s); return -1; }
    NxSection *S = &n->sec[s];
    if (S->check) return 0;
    Verify *v = calloc(1, sizeof *v); if (!v) { nx_err("out of memory"); return -1; }
    snprintf(v->what, sizeof v->what, "%s", what); v->part = S->fs_type == NX_FS_ROMFS ? "RomFS" : "ExeFS";
    const uint64_t *size = &S->size;   // the section as the hashes see it: a patch's image
    if (S->crypt_type == 4) size = S->bktr ? &S->bktr->total : NULL;
    int r = nx_verify_layers(n->hdr, s, S->hash_type, S->sparse != NULL, size, &v->l);
    if (r) {
        int rc = layers_error(r, v, n, s, what);
        v_free(&v->k);
        return rc;
    }
    if (check_levels(v, n, s, what)) {
        v_free(&v->k);
        return -1;
    }
    if (!(v->done = calloc((size_t)((v->l.data.blocks + 63) / 64) + 1, sizeof *v->done))) { nx_err("out of memory"); v_free(&v->k); return -1; }
    v->k.read = v_read; v->k.free = v_free;
    S->check = &v->k;
    if (getenv("NX_DEBUG")) fprintf(stderr, "nximport: %s: section %d (%s) is checked as it is read: %llu blocks of %u bytes from %#llx\n", what, s, v->part,
                                    (unsigned long long)v->l.data.blocks, v->l.data.block, (unsigned long long)v->l.data.off);
    return 0;
}

// How many of a checked section's data blocks were checked so far, of how many (both 0 when it has no check): for the tests and NX_DEBUG
void nx_sec_check_count(const NxNca *n, int s, uint64_t *checked, uint64_t *blocks) {
    *checked = *blocks = 0;
    if (s < 0 || s > 3 || !n->sec[s].check || n->sec[s].check->read != v_read) return;
    const Verify *v = (const Verify *)n->sec[s].check;
    *blocks = v->l.data.blocks;
    for (uint64_t w = 0; w < (v->l.data.blocks + 63) / 64; w++) *checked += (uint64_t)__builtin_popcountll(atomic_load_explicit(&v->done[w], memory_order_relaxed));
}
