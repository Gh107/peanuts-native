// Damaged NCA headers through nx_nca.c itself, over an NCA in memory: sums that wrap are refused before anything is read or allocated.
// tests/test_nx_maps_old_c.py builds and runs it.
#include "nximport.h"
#include "nx_internal.h"
#include <stdio.h>
#include <string.h>

static uint64_t furthest;
static uint8_t body[0x20000];
static int raw(NxStore *s, uint64_t off, void *buf, size_t len) {
    if (off > furthest) furthest = off;
    if (off > s->size || len > s->size - off) { nx_err("read past the store"); return -1; }
    memcpy(buf, body + off, len);
    return 0;
}
static void w32(uint8_t *p, uint32_t v) { memcpy(p, &v, 4); }
static void w64(uint8_t *p, uint64_t v) { memcpy(p, &v, 8); }

// the inverse of nx_aes_xts_decrypt, a sector number big-endian
static void seal(uint8_t *p, uint64_t sector, size_t n) {
    NxAes data, tweak;
    nx_aes_init(&data, nx_keys.header_key);
    nx_aes_init(&tweak, nx_keys.header_key + 16);
    for (; n; n -= 0x200, sector++) {
        uint8_t t[16] = { 0 };
        for (int i = 0; i < 8; i++) t[15 - i] = (uint8_t)(sector >> (8 * i));
        nx_aes_encrypt_block(&tweak, t, t);
        for (int b = 0; b < 0x20; b++, p += 16) {
            for (int i = 0; i < 16; i++) p[i] ^= t[i];
            nx_aes_encrypt_block(&data, p, p);
            for (int i = 0; i < 16; i++) p[i] ^= t[i];
            int carry = 0;
            for (int i = 0; i < 16; i++) { int c = t[i] >> 7; t[i] = (uint8_t)(t[i] << 1 | carry); carry = c; }
            if (carry) t[0] ^= 0x87;
        }
    }
}

// one unencrypted section, whose fs header `fill` completes; what the open and nx_sec_prepare say
static const char *try_nca(void (*fill)(uint8_t *fh, const uint64_t *v), const uint64_t *v) {
    NxNca n; NxContainer c = { .fd = -1 }; NxEntry e = { .name = "t.nca" }; NxStore s = { .size = sizeof body, .raw = raw };
    memset(body, 0, sizeof body);
    memcpy(body + 0x200, "NCA3", 4);
    w32(body + 0x240, 0xC00 / 0x200);
    w32(body + 0x244, sizeof body / 0x200);
    body[0x404] = 1;
    fill(body + 0x400, v);
    seal(body, 0, 0x400);
    seal(body + 0x400, 2, 0x800);
    furthest = 0;
    if (nx_nca_open_store(&n, &c, &e, &s)) return nximport_last_error();
    int rc = nx_sec_prepare(&n, 0);
    nx_nca_close(&n);
    return rc ? nximport_last_error() : "it opened";
}
static void sparse(uint8_t *fh, const uint64_t *v) {
    w64(fh + 0x148, v[1]); w64(fh + 0x150, v[2]);
    memcpy(fh + 0x158, "BKTR", 4); w32(fh + 0x15C, 1); w32(fh + 0x160, 1);
    w64(fh + 0x168, v[0]);
}
static void compressed(uint8_t *fh, const uint64_t *v) {
    w64(fh + 0x180, 0x8000);
    memcpy(fh + 0x188, "BKTR", 4); w32(fh + 0x18C, 1); w32(fh + 0x190, (uint32_t)v[0]);
}

int main(void) {
    int bad = 0;
    nx_keys.loaded = nx_keys.has_header_key = 1;
    for (int i = 0; i < 32; i++) nx_keys.header_key[i] = (uint8_t)(i * 5 + 1);
#define REFUSED(fill, text, ...) do { \
        const char *got = try_nca(fill, (const uint64_t[]){ __VA_ARGS__ }); \
        if (!strstr(got, text) || furthest > sizeof body) { printf("line %d: %s (read at %#llx)\n", __LINE__, got, (unsigned long long)furthest); bad = 1; } \
    } while (0)
    // the table's place from the body's, and the body's place; both sums end inside the NCA once they wrap
    REFUSED(sparse, "sparse table out of bounds", 0xC00, 0 - 0x4C00ull, 0x8000);
    REFUSED(sparse, "sparse table out of bounds", 0 - 0x4000ull, 0, 0x8000);
    REFUSED(sparse, "sparse table out of bounds", 0xC00, sizeof body - 0xC00 - 0x7FFF, 0x8000);   // one byte past the end
    REFUSED(sparse, "bad sparse table (0 entry sets", 0xC00, sizeof body - 0xC00 - 0x8000, 0x8000);   // up to the end: read
    // counts whose entry sets, rounded up, wrapped to 0: 128 GiB were asked for
    REFUSED(compressed, "4294967295 compression entries (not supported)", UINT32_MAX);
    REFUSED(compressed, "4294966615 compression entries (not supported)", UINT32_MAX - 680);
    REFUSED(compressed, "compression table root has 0 entry sets, expected 1", 1);
    return bad;
}
