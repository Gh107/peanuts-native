// The CTGP Deluxe mod library's entry (engine/host/dm_mod.h): the gates it serves, and its init, which keeps the host's table and registers the gates and hooks
#include "ctgp.h"

const dm_mod_host_t *ctgp_host;

__attribute__((visibility("default"))) const int dm_mod_gates[] = {OBS_MK8_CUPS, OBS_MK8_HUD, 0};

__attribute__((visibility("default"))) int dm_mod_init(const dm_mod_host_t *host) {
    if (!host || host->abi != DM_MOD_ABI || host->size < sizeof(dm_mod_host_t)) return -1;
    ctgp_host = host;
    mk8_cups_attach();
    mk8_hud_attach();
    return 0;
}
