// PEANUTS: the pixel-input cover pairs (vka_ppcover.h)
// The preparing step's pairs (vka_pso.c pcl_open, DM_PROFILE_PAIRS) without the pixel-input cover pairs, free of Vulkan so the unit tests (engine/host/tests/t_android_ppcover.c)
// can check it. shader_split.py's separable_pairs and unity_pass_pairs pair every single-stage vertex shader with the few pixel shaders whose inputs cover all the others',
// for vertex output padding (vs_pad). Those rows are no program the game draws, and their shader parts are never linked on the frame path: the cover's fragment part
// matches no real pixel shader. Yoshi's Crafted World prepared 5,029 of them in 27 s for 10 links against 123 misses
// (2026-12-06); 49 release games had only those.
// A cover pixel shader: paired with at least max(64, rows / 8) vertex shaders. A row is left out when its pixel shader is a cover one and its vertex shader has no other
// partner, so a real pair list that shares a pixel shader widely keeps every vertex shader that has a pair of its own. Over all profiles (2026-12-06): 441,157 of
// 1,695,519 rows, every one from pso_pairs.tsv or an all-vertex x all-pixel table.
// Used only with DM_VK_PSO_PREP_COVER=0 (default 1, vka_pso.c pcl_open): the cover pairs' vertex parts make the real programs' background builds ~20x cheaper
// (Age of Calamity unseeded, 2026-12-06), so they are prepared by default.
#ifndef VKA_PPCOVER_H
#define VKA_PPCOVER_H
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct { uint64_t k; uint32_t n, flag; } vkpc_ent;
static inline uint64_t vkpc_key(const uint8_t *pd, size_t row, int half) {   // a row's key: 8 bytes big-endian, as ProfilePairs writes the 16 hexadecimal digits
    uint64_t k = 0; for (int b = 0; b < 8; b++) k = k << 8 | pd[16 * row + 8 * half + b];
    return k ? k : 1;   // (0 marks a free slot)
}
static inline vkpc_ent *vkpc_slot(vkpc_ent *t, size_t cap, uint64_t key) {   // the key's entry, made when absent (cap: a power of two above twice the keys)
    size_t j = (size_t)(key * 0x9e3779b97f4a7c15ull >> 20) & (cap - 1);
    while (t[j].k && t[j].k != key) j = (j + 1) & (cap - 1);
    t[j].k = key;
    return &t[j];
}
// pd: rows of 16 bytes (vertex key, pixel key). Compacts the kept rows in place, in their order; returns how many. *ncover: the cover pixel shaders found.
// Unchanged (all rows kept) under 64 rows, or when memory runs out
static inline size_t vkpc_drop_cover(uint8_t *pd, size_t rows, size_t *ncover) {
    *ncover = 0;
    if (!pd || rows < 64) return rows;
    size_t cap = 1; while (cap < 2 * rows) cap <<= 1;
    vkpc_ent *ps = calloc(cap, sizeof *ps), *vs = calloc(cap, sizeof *vs);
    if (!ps || !vs) { free(ps); free(vs); return rows; }
    for (size_t i = 0; i < rows; i++) vkpc_slot(ps, cap, vkpc_key(pd, i, 1))->n++;
    size_t thr = rows / 8 > 64 ? rows / 8 : 64;
    for (size_t i = 0; i < cap; i++) if (ps[i].k && ps[i].n >= thr) { ps[i].flag = 1; (*ncover)++; }   // (pixel flag 1: a cover shader)
    size_t kept = rows;
    if (*ncover) {
        for (size_t i = 0; i < rows; i++) if (!vkpc_slot(ps, cap, vkpc_key(pd, i, 1))->flag) vkpc_slot(vs, cap, vkpc_key(pd, i, 0))->flag = 1;   // (vertex flag 1: a real partner)
        kept = 0;
        for (size_t i = 0; i < rows; i++) {
            if (vkpc_slot(ps, cap, vkpc_key(pd, i, 1))->flag && !vkpc_slot(vs, cap, vkpc_key(pd, i, 0))->flag) continue;
            if (kept != i) memmove(pd + 16 * kept, pd + 16 * i, 16);
            kept++;
        }
    }
    free(ps); free(vs);
    return kept;
}
#endif
