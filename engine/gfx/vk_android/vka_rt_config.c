// What the replay's configuration (rt-vk-backend/src/runtime_config.rs) takes from the game's profile, whose values are C macros.
#if defined(__ANDROID__)
#include "vka.h"

#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"

extern struct PnEngineConfig g_pn_cfg;
void vka_rt_config_apply_compat(void);

void vka_rt_config_compat(uint32_t vendor, uint32_t device, uint32_t driver_id, uint32_t driver_version, const char *tag) {
    pn_compat_facts(vendor, device, driver_id, driver_version, tag, DM_GAME_PROGRAM_ID);
    vka_rt_config_apply_compat();
    g_pn_cfg.draw.tail_release |= DM_GAME_TAIL_RELEASE;   // the profile is loaded by now; DM_NVN_TAIL_RELEASE, the player's or a row's, wins (rt-vk-backend diag tail_release)
}
#endif
#endif
