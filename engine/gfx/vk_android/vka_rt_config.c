// Core v2 bridge to Rust crates/rt-config (PnEngineConfig + Epoch Gates).
// Compiled into libnxhost.so and initialized once inside vka_init() before device creation.
#if defined(__ANDROID__)
#include "vka.h"

#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "pn_engine_config.h"

static pthread_mutex_t g_rt_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_rt_init;
static struct PnEngineConfig g_pn_cfg;

void vka_rt_config_init(uint32_t baseline, uint64_t holds_mask) {
    pthread_mutex_lock(&g_rt_mu);
    if (!g_rt_init) {
        g_pn_cfg = pn_engine_config_from_env(baseline, holds_mask);
        g_rt_init = 1;
        VLOG("rt-config: baseline=%u epoch=%u gpu_floor=%u zero_idle=%d chunk=%u/%u",
             g_pn_cfg.baseline_epoch,
             pn_epoch_current(),
             (unsigned)g_pn_cfg.power.gpu_floor,
             pn_engine_config_is_zero_idle_cost(&g_pn_cfg) ? 1 : 0,
             g_pn_cfg.gpu.chunk_draws,
             g_pn_cfg.gpu.chunk_pass_draws);
    }
    pthread_mutex_unlock(&g_rt_mu);
}

int vka_rt_config_gpu_floor_beat_default(void) {
    if (!__atomic_load_n(&g_rt_init, __ATOMIC_ACQUIRE)) return 0;
    return (g_pn_cfg.power.gpu_floor == PnGpuFloorPolicy_FixedPct && g_pn_cfg.power.gpu_floor_beat_ms > 0) ? 1 : 0;
}
#else
void vka_rt_config_init(uint32_t baseline, uint64_t holds_mask) {
    (void)baseline;
    (void)holds_mask;
}

int vka_rt_config_gpu_floor_beat_default(void) {
    return 0;
}
#endif
#endif
