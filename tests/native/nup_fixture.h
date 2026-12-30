// SPDX-License-Identifier: GPL-3.0-only
// A small NUP package for the tests of the file system.
#pragma once
#include <stdint.h>
#include <stdio.h>
#include <string.h>
// Written here from SPEC.md's layout (peanuts-docs/development/android/NUP.md), independently of packer/nup_pack.py: four packages (base, two updates, an add-on), raw, empty and
// zstd files, and one extent shared by two files (dedup)
#include "nup_fixture_zst.h"
static void nup_fixture_text(char *out) { for (int i = 0; i < 3000; i++) out += sprintf(out, "line %05d of the compressed file\n", i); }
enum { NUP_ND = 10, NUP_NF = 8 };
static size_t nup_fixture(uint8_t *o) {   // returns the file's size; o has room for 8 KiB
    static const struct { const char *name; int kids[3], nk; } D[NUP_ND] = {
        {"", {1}, 1}, {"romfs", {2, 10 + 0}, 2}, {"data", {10 + 1, 10 + 2, 10 + 3}, 3},          // base: romfs/{data/{a,e,z}, top.txt}
        {"", {4}, 1}, {"romfs", {5}, 1}, {"data", {10 + 4, 10 + 5}, 2},                          // update 65536: romfs/data/{a,z}
        {"", {7}, 1}, {"romfs", {10 + 6}, 1},                                                     // update 131072: romfs/v2.txt
        {"", {9}, 1}, {"romfs", {10 + 7}, 1}};                                                    // add-on 040074a01bf13001: romfs/d.txt
    static const struct { const char *name, *data; int zstd, share; } F[NUP_NF] = {
        {"top.txt", "base-top"}, {"a", "hello"}, {"e", ""}, {"z", NULL, 1}, {"a", "HELLO"}, {"z", NULL, 1, 3}, {"v2.txt", "two"}, {"d.txt", "dlc"}};
    static const struct { uint64_t tid; uint32_t root, romfs, ver; uint8_t kind; } P[4] = {
        {0x040074A01BF12000ull, 0, 1, 0, 0}, {0x040074A01BF12000ull, 3, 4, 65536, 1}, {0x040074A01BF12000ull, 6, 7, 131072, 1}, {0x040074a01bf13001ull, 8, 9, 0, 2}};
    uint8_t toc[4096] = {0}; char pool[256]; size_t pl = 0, no[NUP_ND + NUP_NF];
    for (int i = 0; i < NUP_ND + NUP_NF; i++) { const char *n = i < NUP_ND ? D[i].name : F[i - NUP_ND].name; no[i] = pl; memcpy(pool + pl, n, strlen(n)); pl += strlen(n); }
    size_t o_pk = 0x30, o_dir = o_pk + 4 * 0x40, o_file = o_dir + NUP_ND * 0x18, o_kids = o_file + NUP_NF * 0x50, nkids = 0;
    for (int i = 0; i < NUP_ND; i++) nkids += D[i].nk;
    size_t o_pool = o_kids + 4 * nkids, toc_size = o_pool + pl, blob = (0x80 + toc_size + 15) & ~(size_t)15, at = blob;
    #define W32(b, off, v) do { uint32_t _v = (uint32_t)(v); memcpy((b) + (off), &_v, 4); } while (0)
    #define W64(b, off, v) do { uint64_t _v = (uint64_t)(v); memcpy((b) + (off), &_v, 8); } while (0)
    memcpy(toc, "TOC\x01", 4); W32(toc, 4, 4); W64(toc, 8, NUP_ND); W64(toc, 0x10, NUP_NF); W64(toc, 0x18, o_pool); W64(toc, 0x20, pl);
    for (int i = 0; i < 4; i++) { uint8_t *p = toc + o_pk + 0x40 * i; W64(p, 0, P[i].tid); W32(p, 8, P[i].root); W32(p, 0xC, 0xFFFFFFFFu); W32(p, 0x10, P[i].romfs); W32(p, 0x14, P[i].ver); p[0x18] = P[i].kind; }
    size_t slot = 0;
    for (int i = 0; i < NUP_ND; i++) { uint8_t *d = toc + o_dir + 0x18 * i; W32(d, 0, no[i]); W32(d, 4, strlen(D[i].name)); W32(d, 8, slot); W32(d, 12, D[i].nk);
        for (int j = 0; j < D[i].nk; j++) W32(toc, o_kids + 4 * slot++, D[i].kids[j]); }
    uint64_t xo[NUP_NF] = {0};
    for (int i = 0; i < NUP_NF; i++) {
        uint8_t *r = toc + o_file + 0x50 * i; size_t size = F[i].zstd ? 102000 : strlen(F[i].data), stored = F[i].zstd ? nup_zst_len : size;
        if (F[i].share) xo[i] = xo[F[i].share];
        else if (stored) { xo[i] = at; memcpy(o + at, F[i].zstd ? (const char *)nup_zst : F[i].data, stored); at = (at + stored + 15) & ~(size_t)15; }
        W32(r, 0, no[NUP_ND + i]); W32(r, 4, strlen(F[i].name)); W64(r, 8, size); W64(r, 0x10, stored ? xo[i] : 0); W64(r, 0x18, stored); r[0x40] = (uint8_t)F[i].zstd;
    }
    memcpy(toc + o_pool, pool, pl);
    size_t fsize = at;   // the last extent's padding is part of the file here (SPEC: gaps are zero padding)
    uint8_t *s = o; memset(s, 0, 0x80); memcpy(s, "NUP\x01", 4); s[4] = 0x80; s[6] = 1; W64(s, 8, 0x80); W64(s, 0x10, toc_size);
    plat_sha256(toc, toc_size, s + 0x18); W64(s, 0x38, blob); W64(s, 0x40, fsize); W32(s, 0x48, 4);
    memcpy(o + 0x80, toc, toc_size);
    #undef W32
    #undef W64
    return fsize;
}
static void nup_write(const char *p, const uint8_t *b, size_t n) { FILE *f = fopen(p, "wb"); fwrite(b, 1, n, f); fclose(f); }
