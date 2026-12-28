// SPDX-License-Identifier: GPL-3.0-only
// The generic Android host and desktop replay own runtime storage. Per-title hosts supply their own seed.
#include "profile_rt.h"
#include "schema_stamp.h"   // gen_runtime_profile.py schema-stamp, once per generic build

_Static_assert(sizeof(dm_game_profile_t) == DM_PROFILE_LAYOUT_SIZE, "profile layout differs from the encoder: regenerate schema_stamp.h and every profile.bin");

dm_game_profile_t g_profile;
const unsigned char *dm_vk_prewarm_seed;
size_t dm_vk_prewarm_seed_len;

const char *pn_profile_load(dm_game_profile_t *, const char *);
void pn_profile_env_overrides(dm_game_profile_t *, char *, size_t);
const char *pn_profile_load_seed(const unsigned char **, size_t *, const char *);

const char *profile_rt_load(const char *path) {
    return pn_profile_load(&g_profile, path);
}

void profile_rt_env_overrides(char *msg, size_t n) {
    pn_profile_env_overrides(&g_profile, msg, n);
}

const char *profile_rt_load_seed(const char *path) {
    return pn_profile_load_seed(&dm_vk_prewarm_seed, &dm_vk_prewarm_seed_len, path);
}
