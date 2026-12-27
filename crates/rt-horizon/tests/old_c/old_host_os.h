// SPDX-License-Identifier: GPL-3.0-only
// engine/host/hle_os.c as it was in C, without its comments and without StandardAllocator::Allocate (crates/rt-memory/tests/old_c/old_sa_hook.h). compare_host_os.c checks
// crates/rt-horizon/src/host_os.rs against it. The file that includes it has the host's functions, LOG, die, HLE, HLE_FORCE and DM_GAME_ENV. Its own functions are named old_*.
#pragma once
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define now_ns old_now_ns
#define guest_ns old_guest_ns
#define guest_ticks old_guest_ticks
#define objmap_get old_objmap_get
#define objmap_put old_objmap_put
#define objmap_del old_objmap_del
#define guest_clock_read_wait old_guest_clock_read_wait
#define guest_clock_freeze_for old_guest_clock_freeze_for
#define guest_clock_freeze old_guest_clock_freeze
#define dm_detclock_enabled old_dm_detclock_enabled
#define dm_guest_frame old_dm_guest_frame
#define dm_guest_frame_tick old_dm_guest_frame_tick
#define dm_guest_suspend old_dm_guest_suspend
#define dm_guest_suspended old_dm_guest_suspended
#define dm_guest_suspend_wait old_dm_guest_suspend_wait
#define dm_entropy64 old_dm_entropy64
#define OM_SIZE (1u << 18)
static struct { const void *k; void *v; } g_om[OM_SIZE];
static pthread_mutex_t g_om_lock = PTHREAD_MUTEX_INITIALIZER;
static unsigned om_h(const void *k) { uint64_t x = (uint64_t)k; x ^= x >> 29; x *= 0xbf58476d1ce4e5b9ull; return (unsigned)(x >> 40) & (OM_SIZE - 1); }
void *objmap_get(const void *k) {
    pthread_mutex_lock(&g_om_lock);
    void *r = NULL;
    for (unsigned i = om_h(k);; i = (i + 1) & (OM_SIZE - 1)) {
        if (g_om[i].k == k) { r = g_om[i].v; break; }
        if (!g_om[i].k) break;
    }
    pthread_mutex_unlock(&g_om_lock);
    return r;
}
void objmap_put(const void *k, void *v) {
    pthread_mutex_lock(&g_om_lock);
    for (unsigned i = om_h(k);; i = (i + 1) & (OM_SIZE - 1))
        if (g_om[i].k == k || !g_om[i].k || g_om[i].k == (void *)1) { g_om[i].k = k; g_om[i].v = v; break; }
    pthread_mutex_unlock(&g_om_lock);
}
void *objmap_del(const void *k) {
    pthread_mutex_lock(&g_om_lock);
    void *r = NULL;
    for (unsigned i = om_h(k);; i = (i + 1) & (OM_SIZE - 1)) {
        if (g_om[i].k == k) { r = g_om[i].v; g_om[i].k = (void *)1; g_om[i].v = NULL; break; }
        if (!g_om[i].k) break;
    }
    pthread_mutex_unlock(&g_om_lock);
    return r;
}
uint64_t now_ns(void) {
    static plat_timebase_t tb;
    if (!tb.denom) plat_timebase(&tb);
    return plat_abs_time() * tb.numer / tb.denom;
}
static _Atomic uint64_t g_gfrozen, g_glag, g_gdet, g_guest_frame; static _Atomic int g_gfz, g_gdet_on; static uint64_t g_gdet_step = 1;
uint64_t dm_guest_frame(void) { return atomic_load(&g_guest_frame); }
static int detclock_cfg(void) {
    static int c = -1; if (c < 0) { const char *e = pn_env_get("DM_DETCLOCK"); g_gdet_step = e ? strtoull(e, 0, 0) : 0; c = g_gdet_step > 0; }
    return c;
}
static uint64_t wall_guest_ns(void) { return atomic_load(&g_gfz) ? atomic_load(&g_gfrozen) : now_ns() - atomic_load(&g_glag); }
uint64_t guest_ns(void) { return atomic_load(&g_gdet_on) ? atomic_load(&g_gdet) : wall_guest_ns(); }
uint64_t guest_ticks(void) { return dm_sdk_ounce() ? guest_ns() / 32 : guest_ns() * 12 / 625; }
int dm_detclock_enabled(void) { return detclock_cfg() && atomic_load(&g_gdet_on); }
void dm_guest_frame_tick(void) {
    crash_watch_frame();
    atomic_fetch_add(&g_guest_frame, 1);
    if (!detclock_cfg()) return;
    if (!atomic_load(&g_gdet_on)) {
        atomic_store(&g_gdet, wall_guest_ns()); atomic_store(&g_gdet_on, 1);
        LOG("DM_DETCLOCK: from the first present on, the guest clock advances by presents, step %llu ns", (unsigned long long)g_gdet_step); return;
    }
    if (!atomic_load(&g_gfz)) { atomic_fetch_add(&g_gdet, g_gdet_step); dm_guest_clock_advanced(); }
}
static void guest_clock_freeze_apply(int on) {
    if (on && !atomic_load(&g_gfz)) { atomic_store(&g_gfrozen, now_ns() - atomic_load(&g_glag)); atomic_store(&g_gfz, 1); }
    else if (!on && atomic_load(&g_gfz)) { atomic_store(&g_glag, now_ns() - atomic_load(&g_gfrozen)); atomic_store(&g_gfz, 0); }
}
static pthread_mutex_t g_gfz_mu = PTHREAD_MUTEX_INITIALIZER; static unsigned g_gfz_reasons;
static pthread_cond_t g_gfz_cv = PTHREAD_COND_INITIALIZER; static _Atomic int g_gfz_bg;
void guest_clock_read_wait(void) {
    if (!atomic_load(&g_gfz_bg) || atomic_load(&dm_host_work)) return;
    pthread_mutex_lock(&g_gfz_mu);
    while (g_gfz_reasons & 2u) pthread_cond_wait(&g_gfz_cv, &g_gfz_mu);
    pthread_mutex_unlock(&g_gfz_mu);
}
void guest_clock_freeze_for(int reason, int on) {
    pthread_mutex_lock(&g_gfz_mu);
    if (on) g_gfz_reasons |= 1u << reason; else g_gfz_reasons &= ~(1u << reason);
    guest_clock_freeze_apply(g_gfz_reasons != 0);
    atomic_store(&g_gfz_bg, (g_gfz_reasons & 2u) != 0);
    if (!(g_gfz_reasons & 2u)) pthread_cond_broadcast(&g_gfz_cv);
    pthread_mutex_unlock(&g_gfz_mu);
}
void guest_clock_freeze(int on) { guest_clock_freeze_for(0, on); }
static pthread_mutex_t g_gs_mu = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t g_gs_cv = PTHREAD_COND_INITIALIZER; static _Atomic int g_gs;
void dm_guest_suspend(int on) {
    pthread_mutex_lock(&g_gs_mu);
    atomic_store(&g_gs, on != 0);
    if (!on) pthread_cond_broadcast(&g_gs_cv);
    pthread_mutex_unlock(&g_gs_mu);
}
int dm_guest_suspended(void) { return atomic_load(&g_gs); }
void dm_guest_suspend_wait(void) {
    if (!atomic_load(&g_gs) || atomic_load(&dm_host_work) || !dm_is_guest_thread()) return;
    pthread_mutex_lock(&g_gs_mu);
    while (atomic_load(&g_gs)) pthread_cond_wait(&g_gs_cv, &g_gs_mu);
    pthread_mutex_unlock(&g_gs_mu);
}
static _Atomic uint64_t g_detrng = 0x5357444554524e47ull; static _Atomic uint64_t g_detrng_n;
uint64_t dm_entropy64(void) {
    if (!detclock_cfg()) return ((uint64_t)arc4random() << 32) | arc4random();
    uint64_t z = atomic_fetch_add(&g_detrng, 0x9E3779B97F4A7C15ull) + 0x9E3779B97F4A7C15ull;
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ull; z = (z ^ (z >> 27)) * 0x94D049BB133111EBull; z ^= z >> 31;
    uint64_t n = atomic_fetch_add(&g_detrng_n, 1) + 1; if (n == 1 || n % 1000 == 0) LOG("DM_DETCLOCK: deterministic entropy call %llu", (unsigned long long)n);
    return z;
}
HLE("getentropy", int, g_getentropy, void *p, size_t n) {
    if (!detclock_cfg()) { arc4random_buf(p, n); return 0; }
    for (size_t i = 0; i < n; i += 8) { uint64_t v = dm_entropy64(); memcpy((uint8_t *)p + i, &v, n - i < 8 ? n - i : 8); }
    return 0;
}
HLE_FORCE("_ZN2nn6crypto36GenerateCryptographicallyRandomBytesEPvm", "csrng service; host entropy (the getentropy stream)", void, g_csrng_bytes, void *p, size_t n) {
    g_getentropy(p, n);
}
static const char **g_env_kv;
static void game_env_init(void) {
    const char *e = pn_env_get("DM_GAME_ENV"); if (!e) e = DM_GAME_ENV;
    int n = 0; for (const char *p = e; *p; p++) n += *p == '=';
    if (!(g_env_kv = calloc((size_t)n + 1, sizeof *g_env_kv))) die("game_env allocation failed");
    char *s = strdup(e); int k = 0;
    for (char *t = strtok(s, " "); t && k < n; t = strtok(NULL, " ")) if (strchr(t, '=')) g_env_kv[k++] = t;
    if (k) LOG("game environment (%s): %s", pn_env_get("DM_GAME_ENV") ? "DM_GAME_ENV" : "game profile game_env", e);
    else free(s);
}
static const char *const *game_env(void) { static pthread_once_t once = PTHREAD_ONCE_INIT; pthread_once(&once, game_env_init); return g_env_kv; }
HLE_FORCE("getenv", "the game profile's game_env answers its names; the SDK's own getenv (an empty environ on Horizon) the rest", char *, g_getenv, const char *name) {
    static char *(*orig)(const char *);
    size_t n = name ? strlen(name) : 0;
    for (const char *const *p = game_env(); n && *p; p++) if (!strncmp(*p, name, n) && (*p)[n] == '=') return (char *)*p + n + 1;
    if (!orig && !(orig = guest_sym("getenv"))) return NULL;
    return orig(name);
}
#undef now_ns
#undef guest_ns
#undef guest_ticks
#undef objmap_get
#undef objmap_put
#undef objmap_del
#undef guest_clock_read_wait
#undef guest_clock_freeze_for
#undef guest_clock_freeze
#undef dm_detclock_enabled
#undef dm_guest_frame
#undef dm_guest_frame_tick
#undef dm_guest_suspend
#undef dm_guest_suspended
#undef dm_guest_suspend_wait
#undef dm_entropy64
