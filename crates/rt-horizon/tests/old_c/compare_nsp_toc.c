// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/nsp_toc.rs against the C it was ported from (old_nsp_toc.h): made-up NSPs of up to 4 packages, most with some bytes of their headers and tables changed,
// read by both from memory: the same TOC byte for byte, or the same reason. Built and run by tests/test_nsp_toc_old_c.py. It also fails when a case was hardly ever reached.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
static uint8_t file[1 << 20]; static size_t len;
static int from_memory(int fd, void *out, size_t n, int64_t off) { if (fd != 7 || off < 0 || (uint64_t)off + n > len) { puts("read outside the file"); exit(1); } memcpy(out, file + off, n); return 1; }
static int romfs_image_read(int fd, void *out, size_t n, off_t off) { return from_memory(fd, out, n, off); }
// Entries of one name keep their order in Rust; qsort's depends on the C library
static void in_order(void *base, size_t n, size_t size, int (*cmp)(const void *, const void *)) {
    char *b = base, t[64]; if (size > sizeof t) exit(1);
    for (size_t i = 1; i < n; i++) for (size_t j = i; j && cmp(b + (j - 1) * size, b + j * size) > 0; j--) { memcpy(t, b + j * size, size); memcpy(b + j * size, b + (j - 1) * size, size); memcpy(b + (j - 1) * size, t, size); }
}
#define qsort in_order
#include "old_nsp_toc.h"
#undef qsort
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static size_t marks[64], nmark;   // where headers and tables begin: most changes go there
static void p32(size_t at, uint32_t v) { memcpy(file + at, &v, 4); }
static void p64(size_t at, uint64_t v) { memcpy(file + at, &v, 8); }
static void mark(size_t at) { if (nmark < 64) marks[nmark++] = at; }
static void pad(size_t to) { while (len % to) file[len++] = 0; }

// A PFS0's head for n names: where its data starts. sizes and names are filled in as the files are written
static size_t pfs_head(char names[][80], int n) {
    size_t base = len, str = 0; mark(base); memcpy(file + base, "PFS0", 4); p32(base + 4, (uint32_t)n); p32(base + 12, 0);
    size_t at = base + 0x10 + 0x18 * (size_t)n;
    for (int i = 0; i < n; i++) { p32(base + 0x10 + 0x18 * i + 16, (uint32_t)str); p32(base + 0x10 + 0x18 * i + 20, 0); strcpy((char *)file + at + str, names[i]); str += strlen(names[i]) + 1; }
    p32(base + 8, (uint32_t)str); len = at + str; mark(base + 0x10); return len;
}
static void pfs_file(size_t base, int i, size_t data, size_t start) { p64(base + 0x10 + 0x18 * i, start - data); p64(base + 0x18 + 0x18 * i, len - start); }

static size_t nca_head(int type, uint64_t program) {
    size_t at = len; mark(at + 0x200); mark(at + 0x240); mark(at + 0x400); memset(file + at, 0, 0xC00); memcpy(file + at + 0x200, "NCA3", 4); file[at + 0x205] = (uint8_t)type; p64(at + 0x210, program); len += 0xC00; return at;
}
static void nca_section(size_t nca, int i, size_t start, int romfs, unsigned lead) {
    size_t end = len; pad(512); size_t h = nca + 0x400 + 0x200 * i;
    p32(nca + 0x240 + 16 * i, (uint32_t)((start - nca) / 512)); p32(nca + 0x244 + 16 * i, (uint32_t)((len - nca) / 512));
    file[h + 2] = !romfs; file[h + 3] = romfs ? 3 : 2; file[h + 4] = 1;
    if (romfs) { unsigned lv = 3 + R(5); memcpy(file + h + 8, "IVFC", 4); p32(h + 0x14, lv); p64(h + 0x18 + 24 * (lv - 2), lead); p64(h + 0x20 + 24 * (lv - 2), end - start - lead); }
    else { p64(h + 0x40, lead); p64(h + 0x48, end - start - lead); }
}

// A folder of the tables, with what is in it: its offset. dt and ft are laid down side by side
static uint8_t dt[1 << 16], ft[1 << 16]; static uint32_t nd, nf; static uint64_t data_size;
static uint32_t name_of(uint8_t *to, int seq) { uint32_t n = (uint32_t)sprintf((char *)to, "%c%x%s", 'a' + R(6), seq * 7919 & 0xfff, R(3) ? "" : ".Longer_name"); return n; }
static uint32_t folder(int depth, uint32_t nlen, const uint8_t *name) {
    uint32_t me = nd, end = 0xFFFFFFFFu, last = end; memset(dt + me, 0, 0x18); memset(dt + me + 4, 0xff, 12); memcpy(dt + me + 20, &nlen, 4); if (nlen) memcpy(dt + me + 0x18, name, nlen);
    nd += (0x18 + nlen + 3) & ~3u;
    int dirs = depth < 4 ? (int)R(4) : 0, files = (int)R(5); if (R(300) == 0 && !depth) files = 60;
    for (int i = 0; i < dirs; i++) { uint8_t nm[32]; uint32_t n = name_of(nm, i), c = folder(depth + 1, n, nm); memcpy(dt + (last == end ? me + 8 : last + 4), &c, 4); last = c; }
    last = end;
    for (int i = 0; i < files; i++) {
        uint32_t at = nf; uint64_t size = R(4) ? R(40) : 0; memset(ft + at, 0xff, 0x20); memcpy(ft + at + 8, &data_size, 8); memcpy(ft + at + 16, &size, 8); data_size += size;
        uint32_t n = name_of(ft + at + 0x20, i + 100); memcpy(ft + at + 28, &n, 4); nf += (0x20 + n + 3) & ~3u;
        memcpy(last == end ? dt + me + 12 : ft + last + 4, &at, 4); last = at;
    }
    return me;
}
static void romfs(void) {
    size_t at = len; nd = nf = 0; data_size = 0; folder(0, 0, NULL); mark(at); mark(at + 0x50); mark(at + 0x50 + nd);
    memset(file + at, 0, 0x50); p64(at, 0x50); p64(at + 0x18, 0x50); p64(at + 0x20, nd); p64(at + 0x38, 0x50 + nd); p64(at + 0x40, nf); p64(at + 0x48, 0x50 + nd + nf); len += 0x50;
    memcpy(file + len, dt, nd); len += nd; memcpy(file + len, ft, nf); len += nf; for (uint64_t i = 0; i < data_size; i++) file[len++] = (uint8_t)rnd();
}

static void nsp(void) {
    static char names[16][80]; uint8_t id[8][16]; int packs = 1 + (int)R(4), n = 0; len = nmark = 0;
    for (int p = 0; p < packs; p++) { sprintf(names[n++], "%d.cnmt.nca", p); for (int q = 0; q < 16; q++) { id[p][q] = (uint8_t)rnd(); sprintf(names[n] + 2 * q, "%02x", id[p][q]); } strcat(names[n++], ".nca"); }
    if (!R(4)) strcpy(names[n++], "ticket.tik");
    size_t data = pfs_head(names, n);
    for (int p = 0; p < packs; p++) {
        uint64_t title = 0x0100000000000000ull | rnd() % 0xffffff; int addon = R(2); size_t start = len, nca = nca_head(1, title), s = len; char cn[1][80] = {"Application_x.cnmt"}; unsigned lead = R(3) * 32; len += lead;
        size_t base = len, cd = pfs_head(cn, 1), c = len; uint16_t ext = (uint16_t)(R(3) * 16), cnt = (uint16_t)(1 + R(3)); mark(c); memset(file + c, 0, 0x20 + ext + 0x38 * cnt + 0x20);
        p64(c, title); p32(c + 8, R(3) ? R(9) << 16 : 0); file[c + 12] = addon ? 0x82 : 0x80; memcpy(file + c + 14, &ext, 2); memcpy(file + c + 16, &cnt, 2);
        int own = (int)R(cnt); for (int j = 0; j < cnt; j++) { size_t r = c + 0x20 + ext + 0x38 * j; file[r + 0x36] = j == own ? (addon ? 2 : 1) : 3; if (j == own) memcpy(file + r + 0x20, id[p], 16); }
        len += 0x20 + ext + 0x38 * cnt + 0x20; pfs_file(base, 0, cd, c); nca_section(nca, 0, s, 0, lead); pfs_file(0, 2 * p, data, start);
        start = len; nca = nca_head(addon ? 4 : 0, title); int sec = 0;
        if (R(2)) { s = len; memset(file + len, 1, 40); len += 40; nca_section(nca, sec++, s, 0, 0); }
        if (R(8)) { s = len; lead = R(3) * 16; memset(file + len, 0, lead); len += lead; romfs(); nca_section(nca, sec++, s, 1, lead); }
        pfs_file(0, 2 * p + 1, data, start);
    }
    if (n & 1) { size_t s = len; len += 5; pfs_file(0, n - 1, data, s); }
}
static void damage(void) {
    static const uint32_t odd[] = {0, 1, 2, 5, 0x18, 0x20, 0x4c, 0x7fffffff, 0x80000000u, 0xfffffffeu, 0xffffffffu};
    for (int k = 1 + (int)R(3); k--;) {
        size_t at = R(8) ? marks[R(nmark)] + R(R(2) ? 0x60 : 0x400) : rnd() % len; if (at + 8 > len) continue;
        switch (R(5)) { case 0: file[at] ^= (uint8_t)(1 << R(8)); break; case 1: file[at] = (uint8_t)rnd(); break; case 2: at &= ~(size_t)3; p32(at, odd[R(11)]); break;
                        case 3: at &= ~(size_t)3; { uint32_t v; memcpy(&v, file + at, 4); p32(at, v + R(9) * 4 - 16); } break; default: at &= ~(size_t)7; p64(at, R(2) ? ~0ull - R(64) : rnd() << R(8)); }
    }
    if (!R(12)) len = rnd() % len;
}

int main(void) {
    static struct { char text[40]; long n; } kinds[64]; int nk = 0; long taken = 0, damaged_taken = 0, refused = 0; uint64_t bytes = 0;
    for (int round = 0; round < 60000; round++) {
        nsp(); int bad = R(5) != 0; if (bad) damage();
        uint8_t *a = NULL; uint64_t an = 0; uint32_t ap = 0; char aw[200] = "", bw[200] = ""; size_t room = R(20) ? 200 : 1 + R(30);
        int x = nsp_toc_build(7, len, &a, &an, &ap, aw, room);
        PnNspFile f = {.fd = 7, .size = len, .read = from_memory}; PnNspToc t = {0};
        int y = pn_hz_nsp_toc(&f, malloc, &t, bw, room);
        SAME(x == y && !strcmp(x ? "" : aw, y ? "" : bw), "round %d: %d \"%s\", %d \"%s\"", round, x, aw, y, bw);
        if (x && y) { SAME(an == t.size && ap == t.packages && !memcmp(a, t.data, an), "round %d: the TOC, %llu and %llu bytes", round, (unsigned long long)an, (unsigned long long)t.size); taken++; damaged_taken += bad; bytes += an; }
        else if (room == 200) { refused++; char *c = strrchr(aw, ':'); c = c ? c + 1 : aw; int k = 0; while (k < nk && strncmp(kinds[k].text, c, 12)) k++; if (k < 64) { if (k == nk) nk++, strncpy(kinds[k].text, c, 39); kinds[k].n++; } }
        if (x) free(a);
        if (y) free(t.data);
    }
    SAME(taken > 10000 && damaged_taken > 1000 && refused > 10000 && nk > 14, "too few cases: %ld %ld %ld, %d reasons", taken, damaged_taken, refused, nk);
    if (failed) { printf("%d differences\n", failed); return 1; }
    printf("plaintext NSPs: as the old C (%ld taken, %ld of them damaged, %llu bytes of TOCs; %ld refused, for %d reasons)\n", taken, damaged_taken, (unsigned long long)bytes, refused, nk);
    return 0;
}
