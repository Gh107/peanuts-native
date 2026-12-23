// Bridge to Rust crates/rt-config (PnEngineConfig + PnLiveControls + Epoch Gates).
// Compiled into libnxhost.so and initialized once inside vka_init() before device creation.
#if defined(__ANDROID__)
#include "vka.h"

#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"

static pthread_mutex_t g_rt_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_rt_init;
static struct PnEngineConfig g_pn_cfg;
static struct PnLiveControls g_pn_live;

void vka_rt_config_init(uint32_t baseline, uint64_t holds_mask) {
    pn_rt_env_init();
    pthread_mutex_lock(&g_rt_mu);
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_RELAXED)) {
        g_pn_cfg = pn_engine_config_from_env(baseline, holds_mask);
        pn_live_controls_init(&g_pn_live);
        pn_live_controls_sync_env(&g_pn_live);
        __atomic_store_n(&g_rt_init, 1, __ATOMIC_RELEASE);
        VLOG("rt-config: baseline=%u epoch=%u gpu_floor=%u zero_idle=%d chunk=%u/%u dbg=%#llx",
             g_pn_cfg.baseline_epoch,
             pn_epoch_current(),
             (unsigned)g_pn_cfg.power.gpu_floor,
             pn_engine_config_is_zero_idle_cost(&g_pn_cfg) ? 1 : 0,
             g_pn_cfg.gpu.chunk_draws, g_pn_cfg.gpu.chunk_pass_draws,
             (unsigned long long)g_pn_cfg.debug.flags);
    }
    pthread_mutex_unlock(&g_rt_mu);
}

// A switch a fix row sets: in the env store, and in the live controls when it is one of them (only then their generation moves)
static void compat_set(const char *key, const char *val) {
    pn_rt_env_set_override(key, val);
    pn_live_controls_apply_kv(&g_pn_live, key, val);
}
// The device is known: the fix table's rows for it apply (rt-gpu-hal compat.rs). A switch row sets its switch only where the player did not, then the config is read again
void vka_rt_config_compat(uint32_t vendor, uint32_t device, uint32_t driver_id, uint32_t driver_version, const char *tag) {
    pn_compat_overrides(vka_rt_str(PnConfigStrId_SpvOverride));
    pn_compat_load_kits(pn_rt_env_get("DM_COMPAT_KITS"));   // the signed kits' tables the launcher names (PnkStore.compat), the game's kit first
    pthread_mutex_lock(&g_rt_mu);
    pn_compat_enable(g_pn_cfg.dev.compat, vka_rt_str(PnConfigStrId_CompatSkip));
    pn_compat_facts(vendor, device, driver_id, driver_version, tag, DM_GAME_PROGRAM_ID);
    if (pn_compat_apply_switches(pn_rt_env_get, compat_set))
        g_pn_cfg = pn_engine_config_from_env(g_pn_cfg.baseline_epoch, g_pn_cfg.epoch_holds_mask);
    g_pn_cfg.draw.tail_release |= DM_GAME_TAIL_RELEASE;   // the profile is loaded by now; DM_NVN_TAIL_RELEASE, the player's or a row's, wins (rt-vk-backend diag tail_release)
    pthread_mutex_unlock(&g_rt_mu);
    char line[512];
    while (pn_compat_line(line, sizeof line))
        VLOG("%s", line);
}

int vka_rt_config_gpu_floor_beat_default(void) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) return 0;
    return (g_pn_cfg.power.gpu_floor == PnGpuFloorPolicy_FixedPct && g_pn_cfg.power.gpu_floor_beat_ms > 0) ? 1 : 0;
}

const struct PnEngineConfig *vka_rt_cfg(void) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) return NULL;
    return &g_pn_cfg;
}

struct PnLiveControls *vka_rt_live(void) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) return NULL;
    return &g_pn_live;
}

int vka_rt_epoch_active(uint32_t gate_id) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) return 0;
    return pn_epoch_active(g_pn_cfg.baseline_epoch, gate_id, g_pn_cfg.epoch_holds_mask) ? 1 : 0;
}

const char *vka_rt_str(uint32_t id) {
    return pn_rt_config_str((PnConfigStrId)id);
}

const char *vka_rt_str_or(uint32_t id, const char *fallback) {
    return pn_rt_config_str_or((PnConfigStrId)id, fallback);
}

size_t vka_rt_live_str(uint32_t id, char *out, size_t cap) {
    return (size_t)pn_rt_config_live_str((PnConfigStrId)id, out, (uintptr_t)cap);
}

int vka_rt_auto_key_set(const char *key) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE) || !key) return 0;
    return pn_rt_config_auto_key_is_set(&g_pn_cfg, key) ? 1 : 0;
}

int vka_rt_selftest_frames(void) {
    if (__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) {
        return g_pn_cfg.present.selftest_frames;
    }
    return pn_rt_config_selftest_frames_env();
}

uint64_t vka_rt_debug_flags(void) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) return 0;
    return (g_pn_cfg.debug.flags & ~PN_DBG_LIVE_MASK)
         | atomic_load_explicit(&g_pn_live.debug_flags, memory_order_relaxed);
}

int vka_rt_red_repeat(void) {
    if (__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) {
        return g_pn_cfg.dev.red_repeat;
    }
    return (int)pn_rt_config_red_repeat_env();
}

int vka_rt_force_no_null_desc(void) {
    if (__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) {
        return atomic_load_explicit(&g_pn_live.force_no_null_desc, memory_order_acquire) ? 1 : 0;
    }
    return pn_rt_config_force_no_null_desc_env() ? 1 : 0;
}

void vka_rt_lsfg_env(int *enabled, int *mult, int *target, int *flow) {
    if (__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE) &&
        atomic_load_explicit(&g_pn_live.generation, memory_order_acquire) > 2u) {
        if (enabled) *enabled = atomic_load_explicit(&g_pn_live.lsfg_enabled, memory_order_acquire) ? 1 : 0;
        if (mult) *mult = (int)atomic_load_explicit(&g_pn_live.lsfg_mult, memory_order_acquire);
        if (target) *target = (int)atomic_load_explicit(&g_pn_live.lsfg_target, memory_order_acquire);
        if (flow) *flow = (int)atomic_load_explicit(&g_pn_live.lsfg_flow_pct, memory_order_acquire);
        return;
    }
    bool en = false;
    int32_t m = 2, t = 0, f = 0;
    pn_rt_config_lsfg_env(&en, &m, &t, &f);
    if (enabled) *enabled = en ? 1 : 0;
    if (mult) *mult = (int)m;
    if (target) *target = (int)t;
    if (flow) *flow = (int)f;
}

void vka_rt_hal_force_flags(int *force_shadow, int *force_bcn_fallback) {
    if (__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) {
        if (force_shadow) *force_shadow = g_pn_cfg.dev.force_shadow ? 1 : 0;
        if (force_bcn_fallback) *force_bcn_fallback = g_pn_cfg.dev.force_bcn_fallback ? 1 : 0;
        return;
    }
    bool shadow = false, bcn = false;
    pn_rt_config_hal_force_flags_env(&shadow, &bcn);
    if (force_shadow) *force_shadow = shadow ? 1 : 0;
    if (force_bcn_fallback) *force_bcn_fallback = bcn ? 1 : 0;
}

int vka_rt_fd_alias_enabled(void) {
    if (__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) {
        return g_pn_cfg.mem.fd_alias ? 1 : 0;
    }
    return pn_rt_config_fd_alias_env() ? 1 : 0;
}

int vka_rt_thermal_cap(void) {
    if (__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) {
        return g_pn_cfg.power.thermal_cap_30fps ? 1 : 0;
    }
    return pn_rt_config_thermal_cap_env() ? 1 : 0;
}
#endif
#endif
