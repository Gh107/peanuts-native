// SPDX-License-Identifier: GPL-3.0-only
// The rules for aliased storage images as they were in C (engine/gfx/vk_android/vka_csalias.h), kept as the reference of compare.c.
// The engine uses crates/rt-texture/src/storage_alias.rs, which holds the rules and the reasons for them.
#pragma once
#include <stdint.h>
typedef struct {
    uint64_t serial;
    uint32_t fmt;
    uint8_t cls;
    uint8_t rw;
    uint32_t lv;
    uint32_t ly0, nly;
} vka_csa_bind;
static inline int vka_csa_find(const vka_csa_bind *b, int n, int *out_idx, int max_out) {
    int out = 0;
    for (int i = 0; i < n && out < max_out; i++) {
        if (b[i].rw || !b[i].serial) continue;
        for (int j = 0; j < n; j++) {
            if (j == i || !b[j].rw || b[j].serial != b[i].serial) continue;
            if (b[i].lv != b[j].lv) continue;
            if (b[i].ly0 >= b[j].ly0 + b[j].nly || b[j].ly0 >= b[i].ly0 + b[i].nly) continue;
            if (b[i].cls == b[j].cls && (!b[i].fmt || !b[j].fmt || b[i].fmt == b[j].fmt)) continue;
            out_idx[out++] = i;
            break;
        }
    }
    return out;
}
enum { VKA_CSA_CACHE = 8 };
typedef struct {
    uint32_t img_f, view_f, vt;
    uint32_t w, h, layers;
    uint64_t use;
    uint8_t valid;
} vka_csa_key;
static inline int vka_csa_slot_find(const vka_csa_key *slots, int n, const vka_csa_key *want, uint32_t used_mask) {
    for (int i = 0; i < n; i++) {
        if ((used_mask & (1u << i)) || !slots[i].valid) continue;
        if (slots[i].img_f == want->img_f && slots[i].view_f == want->view_f && slots[i].vt == want->vt &&
            slots[i].w == want->w && slots[i].h == want->h && slots[i].layers == want->layers)
            return i;
    }
    return -1;
}
static inline int vka_csa_slot_pick(const vka_csa_key *slots, int n, uint32_t used_mask) {
    int best = -1;
    for (int i = 0; i < n; i++) {
        if (used_mask & (1u << i)) continue;
        if (!slots[i].valid) return i;
        if (best < 0 || slots[i].use < slots[best].use) best = i;
    }
    return best;
}
