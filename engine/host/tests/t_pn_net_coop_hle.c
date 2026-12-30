// The upstream socket hooks and local play history used by t_pn_net_coop.c.
#include "../hle_net.c"
const char *dm_main_build_id(void) { return dm_main_build(); }   // hle.c

Result t_upstream_key(void *k, const void *u, int local) {
    return pn_hz_friend_key(k, u, local, coop_env_uid);
}
