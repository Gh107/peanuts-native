// SPDX-License-Identifier: GPL-3.0-only
// The services of crates/rt-horizon/src/host_os for the C host's own tests (engine/host/tests), which run them with the real loader.c and co-op module: the hooks from the
// tables the loader reads, under the names they had in C. The library is the one with the feature c-services (engine/host/tests/Makefile SVC_LINK).
#pragma once
#include "hle.h"
void pn_rt_env_refresh(void);   // the Rust reads the environment as it was at the first look, or at the last call of this
static void *service_hook(const hle_force_ent *table, size_t n, const char *name) {
    for (size_t i = 0; i < n; i++) if (!strcmp(table[i].name, name)) return table[i].fn;
    die("%s is not registered", name);
}
#define SERVICE(table, ret, cname, mangled, params, args) static inline ret cname params { return ((ret (*) params)service_hook(table, sizeof table / sizeof *table, mangled)) args; }

#ifdef HOOKS_RO
extern const hle_force_ent pn_hle_ro_force[12];
typedef struct { void *module; uint32_t state, pad; const void *image; void *buffer; } ro_module;   // nn::ro::Module
SERVICE(pn_hle_ro_force, Result, h_ro_LookupSymbol, "_ZN2nn2ro12LookupSymbolEPmPKc", (uintptr_t *out, const char *name), (out, name))
SERVICE(pn_hle_ro_force, Result, h_ro_LookupModuleSymbol, "_ZN2nn2ro18LookupModuleSymbolEPmPKNS0_6ModuleEPKc", (uintptr_t *out, const void *mod, const char *name), (out, mod, name))
SERVICE(pn_hle_ro_force, Result, h_ro_GetBufferSize, "_ZN2nn2ro13GetBufferSizeEPmPKv", (size_t *out, const void *image), (out, image))
SERVICE(pn_hle_ro_force, Result, h_ro_LoadModule, "_ZN2nn2ro10LoadModuleEPNS0_6ModuleEPKvPvmi", (void *mod, const void *image, void *buf, size_t size, int flag), (mod, image, buf, size, flag))
SERVICE(pn_hle_ro_force, void, h_ro_UnloadModule, "_ZN2nn2ro12UnloadModuleEPNS0_6ModuleE", (void *mod), (mod))
SERVICE(pn_hle_ro_force, Result, h_ro_RegisterModuleInfo, "_ZN2nn2ro18RegisterModuleInfoEPNS0_16RegistrationInfoEPKv", (void *info, const void *nrr), (info, nrr))
#endif

#ifdef HOOKS_SF
extern const hle_force_ent pn_hle_sf_force[13];
int sf_session_slot(uint32_t h);
SERVICE(pn_hle_sf_force, Result, h_sf_Connect, "_ZN2nn2sf4hipc20ConnectToHipcServiceEPNS_3svc6HandleEPKc", (uint32_t *out, const char *name), (out, name))
#endif

#ifdef HOOKS_OFFLINE
extern const hle_force_ent pn_hle_offline_force[127];
SERVICE(pn_hle_offline_force, Result, plain_h_ldn_WlCtl, "_ZN2nn3ldn32SetWirelessControllerRestrictionENS0_29WirelessControllerRestrictionE", (int r), (r))
SERVICE(pn_hle_offline_force, int, plain_h_sk_Errno, "_ZN2nn6socket12GetLastErrnoEv", (void), ())
SERVICE(pn_hle_offline_force, int, plain_h_sk_Bind, "_ZN2nn6socket4BindEiPK8sockaddrj", (int s, const void *a, unsigned n), (s, a, n))
SERVICE(pn_hle_offline_force, int, plain_h_sk_Connect2, "_ZN2nn6socket7ConnectEiPK8sockaddrj", (int s, const void *a, unsigned n), (s, a, n))
SERVICE(pn_hle_offline_force, int, plain_h_sk_Accept2, "_ZN2nn6socket6AcceptEiP8sockaddrPj", (int s, void *a, unsigned *n), (s, a, n))
SERVICE(pn_hle_offline_force, void, plain_h_nifm_LocalMode, "_ZN2nn4nifm19SetLocalNetworkModeEb", (unsigned on), (on))
SERVICE(pn_hle_offline_force, Result, plain_h_fr_PlayHist2, "_ZN2nn7friends14AddPlayHistoryERKNS_7account3UidERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameESA_", (const void *u, const void *k, const void *a, const void *b), (u, k, a, b))
SERVICE(pn_hle_offline_force, Result, plain_h_fr_BlockedAvail, "_ZN2nn7friends32CheckBlockedUserListAvailabilityEPbRKNS_7account3UidE", (uint8_t *out, const void *uid), (out, uid))
#endif

#ifdef HOOKS_MISC
extern const hle_force_ent pn_hle_misc_force[141];
#endif
