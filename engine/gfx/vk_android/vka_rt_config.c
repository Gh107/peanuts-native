// What the replay's configuration (rt-vk-backend/src/runtime_config.rs) takes from the game's profile, whose values are C macros.
#if defined(__ANDROID__)
#include "vka.h"
#include <stdbool.h>

#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
void vka_rt_config_apply_compat(uint32_t vendor, uint32_t device, uint32_t driver_id, uint32_t driver_version, const char *tag, uint64_t title, bool tail_release);

void vka_rt_config_compat(uint32_t vendor, uint32_t device, uint32_t driver_id, uint32_t driver_version, const char *tag) {
    vka_rt_config_apply_compat(vendor, device, driver_id, driver_version, tag, DM_GAME_PROGRAM_ID, DM_GAME_TAIL_RELEASE);
}
#endif
#endif
