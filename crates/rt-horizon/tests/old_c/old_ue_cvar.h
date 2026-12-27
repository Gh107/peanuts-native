// SPDX-License-Identifier: GPL-3.0-only
// engine/host/hle_uecvar.c as it was in C, with stand-ins for what it used of the host: the modules, the memory reads and writes, the phone's memory, and a log kept in a
// buffer. compare_ue_cvar.c holds rt-horizon's ue_cvar.rs to it.
#ifndef OLD_UE_CVAR_H
#define OLD_UE_CVAR_H
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pn_horizon.h"

typedef struct { char name[16]; uint8_t *base; PnUeCvar ue_cvar[8]; int n_ue_cvar; } module_t;
static module_t g_mod[3]; static int g_nmod;
static int g_profile_mb, g_ram_cap;   // the profile's ue_texture_pool, and what the phone's memory allows (0: anything)
#define DM_GAME_UE_TEXTURE_POOL g_profile_mb
static int32_t pn_mem_ue_pool_target_mb(int32_t mb, int as_it_is) { return mb <= 0 ? 0 : as_it_is || !g_ram_cap || mb < g_ram_cap ? mb : g_ram_cap; }
static const char *pn_env_get(const char *key) { return getenv(key); }
static int plat_mem_read(uint64_t a, void *out, size_t n);
static void dm_guest_write_prepare(void *p, size_t n);
static char old_log[1 << 14]; static size_t old_logn;
#define LOG(fmt, ...) do { if (old_logn < sizeof old_log) old_logn += (size_t)snprintf(old_log + old_logn, sizeof old_log - old_logn, "[dm] " fmt "\n", ##__VA_ARGS__); } while (0)

// Unreal console variables found by packer/ue_cvar.py (UE_CVAR:<name> fixups; value pointers at +0x10 for game/render thread) and ue_texture_pool (r.Streaming.PoolSize).
static int rd(uint64_t a, void *out, size_t n) { return a >= 0x1000 && !plat_mem_read(a, out, n); }
// main's offset of the TAutoConsoleVariable registered under `name`, 0 if the rewriter found none (not an Unreal main, not one of ue_cvar.py's NAMES, or registered at two objects)
static uint64_t old_ue_cvar(const char *name) {
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main"))
        for (int k = 0; k < g_mod[i].n_ue_cvar; k++) if (!strcmp(g_mod[i].ue_cvar[k].name, name)) return g_mod[i].ue_cvar[k].off;
    return 0;
}
// r.Streaming.PoolSize (MB): raised when smaller than target (DM_UE_TEXTURE_POOL or game profile ue_texture_pool, RAM-capped on < 10 GiB (LowMem 300, Mid 400)); 0 leaves the game's value, larger or -1 stays
static void old_ue_cvar_tick(void) {
    static int state = -1, target, nlog; static uint64_t obj_off; static const char *src;
    if (!state) return;
    if (state < 0) {
        state = 0;
        const char *e = pn_env_get("DM_UE_TEXTURE_POOL");
        target = e ? atoi(e) : DM_GAME_UE_TEXTURE_POOL; src = e ? "DM_UE_TEXTURE_POOL" : "game profile ue_texture_pool";
        int raw = target;
        target = pn_mem_ue_pool_target_mb(raw, e != NULL);
        if (!e && target < raw) src = "game profile ue_texture_pool (RAM-capped)";
        if (target <= 0) { if (DM_GAME_UE_TEXTURE_POOL) LOG("main: Unreal r.Streaming.PoolSize left as the game sets it (%s)", src); return; }
        obj_off = old_ue_cvar("r.Streaming.PoolSize");
        if (!obj_off) { LOG("[RED] main: Unreal r.Streaming.PoolSize not found in main by the rewriter (ue_cvar.py; %s %d MB not applied)", src, target); return; }
        LOG("main: Unreal r.Streaming.PoolSize at main+%#llx, raised to %d MB (%s)", (unsigned long long)obj_off, target, src);
        state = 1;
    }
    uint8_t *base = NULL;
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main")) base = g_mod[i].base;
    uint64_t val;
    if (!base || !rd((uint64_t)(uintptr_t)(base + obj_off + 0x10), &val, sizeof val) || !val) return;   // not created yet
    for (int c = 0; c < 2; c++) {
        int32_t cur, *p = (int32_t *)(uintptr_t)(val + 4 * (uint64_t)c);
        if (!rd((uint64_t)(uintptr_t)p, &cur, sizeof cur) || cur <= 0 || cur >= target) continue;
        dm_guest_write_prepare(p, sizeof *p); __atomic_store_n(p, target, __ATOMIC_RELAXED);
        if (nlog < 8) { nlog++; LOG("main: Unreal r.Streaming.PoolSize (%s thread) %d → %d MB (%s)", c ? "render" : "game", cur, target, src); }
    }
}
#endif
