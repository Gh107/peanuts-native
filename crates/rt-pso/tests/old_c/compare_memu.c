// SPDX-License-Identifier: GPL-3.0-only
// Task and mesh modules through compute, by rt-pso (src/memu) and by the C it was (old_memu_spv.c): the same layouts, record words, modules, locations and refusals,
// word for word (but a task payload no device takes: refused now), for the fixtures of engine/host/tests/memu, for changed and grown copies of them, and for made-up layouts. (tests/test_memu_old_c.py)
#include "old_memu_spv.h"
#include "pn_pso.h"
#include "vka_memu_abi.h"
#include "memu_fixtures.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

_Static_assert(sizeof(PnMemuLayout) == sizeof(vka_memu_layout), "one layout");
static unsigned long made, refused;
static uint64_t seed = 0x9e3779b97f4a7c15;
static uint32_t below(uint32_t n) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return (uint32_t)(seed >> 33) % n; }
static void fail(const char *what, const char *of, const char *was, const char *now) {
    printf("compare_memu: %s of %s differs (C: '%s', Rust: '%s')\n", what, of, was, now); exit(1);
}
static void same_module(const char *what, const char *of, uint32_t *was, size_t nwas, const char *ewas, uint32_t *now, size_t nnow, const char *enow) {
    if (!was != !now || strcmp(ewas, enow) || (was && (nwas != nnow || memcmp(was, now, nwas * 4)))) fail(what, of, ewas, enow);
    if (was) made++; else refused++;
    free(was); free(now);
}
static void same_vertex(const vka_memu_layout *was, const PnMemuLayout *now, const char *of) {
    char a[256] = "", b[256] = ""; size_t n = 0, k = 0;
    uint32_t *x = vka_memu_vs(was, &n, a, sizeof a), *y = pn_pso_memu_vs(now, &k, b, sizeof b);
    same_module("the vertex shader", of, x, n, a, y, k, b);
    uint32_t r[2][VKA_MEMU_REC_WORDS];
    for (int i = 0; i < VKA_MEMU_REC_WORDS; i++) r[0][i] = r[1][i] = below(9);
    vka_memu_rec_mesh(was, r[0]); pn_pso_memu_rec_mesh(now, r[1]);
    if (memcmp(r[0], r[1], sizeof r[0])) fail("the record", of, "", "");
    if (vka_memu_vs_locs(was) != pn_pso_memu_vs_locs(now)) fail("the written locations", of, "", "");
}
static void same(const uint32_t *w, size_t nw, const char *of) {
    char a[256] = "", b[256] = ""; size_t n = 0, k = 0;
    vka_memu_layout was; PnMemuLayout now;
    int x = vka_memu_layout_of(w, nw, &was, a, sizeof a), y = pn_pso_memu_layout_of(w, nw, &now, b, sizeof b);
    if (x && was.payload_words > 1 << 16) {   // refused now: the C made code for each word until the memory was gone
        if (y || strncmp(b, "a task payload of ", 18)) fail("a payload without end", of, a, b);
        return;
    }
    if (x != y || strcmp(a, b) || (x && memcmp(&was, &now, sizeof was))) fail("the layout", of, a, b);
    if (x) same_vertex(&was, &now, of);
    uint32_t *p = vka_memu_cs(w, nw, &n, a, sizeof a), *q = pn_pso_memu_cs(w, nw, &k, b, sizeof b);
    same_module("the compute form", of, p, n, a, q, k, b);
    p = vka_memu_fs_flat(w, nw, &n, a, sizeof a); q = pn_pso_memu_fs_flat(w, nw, &k, b, sizeof b);
    same_module("the flat pixel shader", of, p, n, a, q, k, b);
    uint64_t in[2] = {1, 1}; int r = vka_memu_fs_input_locs(w, nw, &in[0]), t = pn_pso_memu_fs_input_locs(w, nw, &in[1]);
    snprintf(a, sizeof a, "%d %llx", r, (unsigned long long)in[0]); snprintf(b, sizeof b, "%d %llx", t, (unsigned long long)in[1]);
    if (strcmp(a, b)) fail("the read locations", of, a, b);
}
// A copy with a few operands changed to others that stay below the id bound (the C read past its tables for the rest)
static void changed(const uint32_t *w, size_t nw, const char *of) {
    static uint32_t c[4096]; memcpy(c, w, nw * 4);
    for (uint32_t k = 1 + below(3); k--;) {
        size_t i = 5;
        for (uint32_t skip = below(400); skip--;) { i += c[i] >> 16; if (i >= nw) i = 5; }
        uint32_t op = c[i] & 0xffff, len = c[i] >> 16;
        if (len < 2 || op == 10 || op == 11 || op == 15 || op == 5 || op == 6) continue;   // (strings and the entry point stay)
        c[i + 1 + below(len - 1)] = 1 + below(below(3) || c[3] < 49 ? c[3] - 1 : 48);   // (0 is no id)
    }
    same(c, nw, of);
}
// A copy with what the fixtures lack: Function locals (a bool without an initializer, one with, a number), signed values as index and as value, and random loads,
// stores, chains, copies and calls of the outputs before the last return
static void grown(const uint32_t *w, size_t nw, const char *of) {
    enum { OpTypeBool = 20, OpTypeInt = 21, OpTypePointer = 32, OpFunction = 54, OpVariable = 59, OpLabel = 248, OpReturn = 253 };
    static uint32_t c[8192]; uint32_t boolean = 0, num[2] = {0}, out[16], nout = 0, some[64], nsome = 0; size_t n = 5, first_fn = 0, last = 0;
    for (size_t i = 5; i < nw; i += w[i] >> 16) {
        uint32_t op = w[i] & 0xffff;
        if (op == OpTypeBool) boolean = w[i + 1];
        if (op == OpTypeInt) num[w[i + 3] != 0] = w[i + 1];
        if (op == OpVariable && w[i + 3] == 3 && nout < 16) out[nout++] = w[i + 2];
        if (op == OpFunction && !first_fn) first_fn = i;
        if (op == OpReturn) last = i;
    }
    if (!boolean || !num[0]) return;
    memcpy(c, w, 20);
    uint32_t id = w[3], sint = num[1] ? num[1] : id++, p_bool = id++, p_num = id++, yes = id++, signed1 = id++;
#define PUT(...) do { const uint32_t x[] = {__VA_ARGS__}; memcpy(c + n, x, sizeof x); c[n] |= (uint32_t)(sizeof x / 4) << 16; n += sizeof x / 4; } while (0)
    int locals = 0;
    for (size_t i = 5; i < nw; i += w[i] >> 16) {
        uint32_t op = w[i] & 0xffff;
        if (i == first_fn) {
            if (!num[1]) PUT(OpTypeInt, sint, 32, 1);
            PUT(OpTypePointer, p_bool, 7, boolean); PUT(OpTypePointer, p_num, 7, num[0]); PUT(41, boolean, yes); PUT(43, sint, signed1, 1);
        }
        if (i == last) {
            some[nsome++] = signed1; some[nsome++] = yes; some[nsome++] = 1 + below(w[3] - 1);
            uint32_t s = id++; PUT(124, sint, s, 1 + below(w[3] - 1)); some[nsome++] = s;   // OpBitcast
            for (uint32_t k = below(6); k--;) {
                uint32_t to = nout && below(4) ? out[below(nout)] : some[below(nsome)], a = some[below(nsome)], b = some[below(nsome)], r = id;
                switch (below(8)) {
                case 0: PUT(61, sint, r, to); id++; some[nsome++] = r; break;   // OpLoad
                case 1: PUT(63, to, 1 + below(w[3] - 1)); break;   // OpCopyMemory
                case 2: PUT(57, sint, r, 1 + below(w[3] - 1), a, below(2) ? to : b); id++; break;   // OpFunctionCall
                case 3: PUT(65, 1 + below(w[3] - 1), r, to, a, b); id++; some[nsome++] = r; PUT(62, r, some[below(nsome)]); break;
                default: PUT(65 + below(2), 1 + below(w[3] - 1), r, to, a); id++; some[nsome++] = r; PUT(62, r, some[below(nsome)]); break;   // a chain and a store through it
                }
            }
        }
        memcpy(c + n, w + i, (w[i] >> 16) * 4); n += w[i] >> 16;
        if (op == OpLabel && locals < 2) { PUT(OpVariable, p_bool, id, 7); id++; PUT(OpVariable, p_bool, id, 7, yes); id++; PUT(OpVariable, p_num, id, 7); id++; locals++; }
    }
    c[3] = id;
    same(c, n, of);
}

int main(int argc, char **argv) {
    static const struct { const uint32_t *w; size_t n; const char *name; } all[] = {
        {MEMU_MESH_TRI, sizeof MEMU_MESH_TRI / 4, "mesh_tri"}, {MEMU_MESH_PTS, sizeof MEMU_MESH_PTS / 4, "mesh_pts"},
        {MEMU_TASK, sizeof MEMU_TASK / 4, "task"}, {MEMU_FS_PRIM, sizeof MEMU_FS_PRIM / 4, "fs_prim"},
    };
    int rounds = argc > 1 ? atoi(argv[1]) : 1500;
    if (argc > 2) seed += strtoull(argv[2], NULL, 0);
    for (int i = 0; i < 4; i++) {
        if (all[i].n > 4096) return printf("compare_memu: %s is larger than the copy\n", all[i].name), 1;
        same(all[i].w, all[i].n, all[i].name);
        for (size_t n = 0; n < all[i].n; n++) same(all[i].w, n, "a cut module");
        for (int k = 0; k < rounds; k++) { changed(all[i].w, all[i].n, all[i].name); grown(all[i].w, all[i].n, all[i].name); }
    }
    for (int k = 0; k < rounds; k++) {
        vka_memu_layout l = {.max_v = below(257), .max_p = below(257), .points = below(2), .point_size = below(2), .cull = below(2), .task = !below(50)};
        l.nvloc = (int)below(33); l.nploc = below(2) ? (int)below(33) : 0;
        for (int i = 0; i < l.nvloc; i++) l.vloc[i] = (uint8_t)below(32);
        for (int i = 0; i < l.nploc; i++) l.ploc[i] = (uint8_t)below(32);
        l.vw = 4 + (uint32_t)l.point_size + 4 * (uint32_t)l.nvloc; l.pw = (l.points ? 1 : 3) + (uint32_t)l.cull + 4 * (uint32_t)l.nploc;
        l.indexed = !l.points && !l.nploc && !l.cull;
        PnMemuLayout now; memcpy(&now, &l, sizeof now);
        same_vertex(&l, &now, "a made-up layout");
    }
    printf("compare_memu: ok, %lu modules made the same and %lu refused for the same reason\n", made, refused);
    return 0;
}
