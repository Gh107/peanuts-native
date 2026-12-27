// SPDX-License-Identifier: GPL-3.0-only
// StandardAllocator::Allocate's takeover of engine/host/hle_os.c as it was in C, without its comments, its %p spelled out: glibc writes a null one as (nil), Android as 0x0. compare_sa_hook.c checks crates/rt-memory/src/sa_align/hook.rs against it.
// The file that includes it has the host's functions and modules, LOG, die, HLE_FORCE and DM_GAME_ALLOC_BIG_ALIGN.
#pragma once
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pn_memory.h"
static void *(*g_sa_alloc)(void *, size_t), *(*g_sa_alloc_al)(void *, size_t, size_t);
static size_t (*g_sa_free_size)(const void *), (*g_sa_free_big)(const void *);
static bool g_sa_big_align;
static pthread_once_t g_sa_once = PTHREAD_ONCE_INIT;
static void sa_init(void) {
    module_t *ms = NULL; for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "sdk")) ms = &g_mod[i];
    g_sa_alloc = ms ? module_sym(ms, "_ZN2nn3mem17StandardAllocator8AllocateEm") : NULL;
    g_sa_alloc_al = ms ? module_sym(ms, "_ZN2nn3mem17StandardAllocator8AllocateEmm") : NULL;
    if (!g_sa_alloc || !g_sa_alloc_al) die("StandardAllocator::Allocate not found in the SDK");
    g_sa_free_size = ms ? module_sym(ms, "_ZNK2nn3mem17StandardAllocator16GetTotalFreeSizeEv") : NULL;
    g_sa_free_big = ms ? module_sym(ms, "_ZNK2nn3mem17StandardAllocator18GetAllocatableSizeEv") : NULL;
    const char *why; g_sa_big_align = pn_mem_sa_align_on(pn_env_get("DM_ALLOC_BIG_ALIGN"), DM_GAME_ALLOC_BIG_ALIGN, &why);
    LOG("StandardAllocator::Allocate: allocations ≥ 64 KB %s (%s; a memory pool's GPU address on hardware, see rt-memory sa_align.rs)", g_sa_big_align ? "are 64 KB aligned" : "keep the SDK's alignment", why);
}
HLE_FORCE("_ZN2nn3mem17StandardAllocator8AllocateEm", "blocks of 64 KB and more 64 KB aligned for every game (a memory pool's GPU address on hardware, rt-memory sa_align.rs; DM_ALLOC_BIG_ALIGN=0 off), smaller ones passed straight to the SDK", void *, h_mem_SAAllocate, void *self, size_t size) {
    pthread_once(&g_sa_once, sa_init);
    size_t align = pn_mem_sa_align_for(size, g_sa_big_align); if (!align) return g_sa_alloc(self, size);
    void *p = g_sa_alloc_al(self, size, align); PnSaResult res = PnSaResult_Aligned;
    if (!p) { p = g_sa_alloc(self, size); res = p ? PnSaResult_Fallback : PnSaResult_Refused; }
    PnSaCounts c;
    if (pn_mem_sa_note(size, res, &c)) {
        double M = 1048576.0;
        LOG("%sStandardAllocator::Allocate: %s %#zx at 0x%llx; aligned so far %llu (%.1f MiB, %llu a whole number of 4 KB pages), refused aligned %llu, refused %llu; at most %.1f MiB left unused before them; heap free %.1f MiB, largest block %.1f MiB",
            res == PnSaResult_Aligned ? "" : "[RED] ", res == PnSaResult_Aligned ? "64 KB aligned" : res == PnSaResult_Fallback ? "refused 64 KB aligned, given unaligned:" : "refused:", size, (unsigned long long)(uintptr_t)p,
            (unsigned long long)c.n, c.bytes / M, (unsigned long long)c.pool_shape,
            (unsigned long long)c.fallback, (unsigned long long)c.refused, c.unused_max / M,
            g_sa_free_size ? g_sa_free_size(self) / M : -1.0, g_sa_free_big ? g_sa_free_big(self) / M : -1.0);
    }
    return p;
}
