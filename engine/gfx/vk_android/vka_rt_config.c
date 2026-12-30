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

const struct PnEngineConfig *vka_rt_cfg(void) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) return NULL;
    return &g_pn_cfg;
}

struct PnLiveControls *vka_rt_live(void) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) return NULL;
    return &g_pn_live;
}

// The replay reads these through rt-vk-backend/src/runtime_config.rs.
#endif
#endif
