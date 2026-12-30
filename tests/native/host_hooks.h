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

#ifdef HOOKS_NET
#include <stdatomic.h>
#include <time.h>
#include "../../engine/include/pn_multiplayer.h"
extern const hle_force_ent pn_hle_net_force[101];
int dm_sk_geterr(void), dm_sk_poll(void *fds, uint64_t n, int ms), dm_sk_select(int nfds, uint64_t *r, uint64_t *w, uint64_t *e, const int64_t *tv);
#define t_skerr dm_sk_geterr()
enum { SK_ENETDOWN = 100, SK_ENETDOWN_OFF = 50, SK_EAGAIN = 11, SK_EAGAIN_OFF = 35, SK_EBADF = 9, LIBC_EBADF = 9, LIBC_EAGAIN = 11, LIBC_EINVAL = 22 };   // (_OFF: without a co-op node)
#define NET(ret, cname, mangled, params, args) SERVICE(pn_hle_net_force, ret, cname, mangled, params, args)
NET(int, h_nifm_Available, "_ZN2nn4nifm18IsNetworkAvailableEv", (void), ())
NET(Result, h_ssl_Initialize, "nnsslInitialize", (void), ())
NET(Result, h_ssl_Finalize, "nnsslFinalize", (void), ())
NET(Result, h_ssl_InitCpp, "_ZN2nn3ssl10InitializeEv", (void), ())
NET(Result, h_ssl_FinCpp, "_ZN2nn3ssl8FinalizeEv", (void), ())
NET(int, h_sk_EventFd, "_ZN2nn6socket7EventFdEmNS0_12EventFdFlagsE", (uint64_t v, int f), (v, f))
NET(int, h_sk_EventFdRead, "_ZN2nn6socket11EventFdReadEiPm", (int fd, uint64_t *v), (fd, v))
NET(int, h_sk_EventFdWrite, "_ZN2nn6socket12EventFdWriteEim", (int fd, uint64_t v), (fd, v))
NET(int, h_sk_Socket, "_ZN2nn6socket6SocketENS0_6FamilyENS0_4TypeENS0_8ProtocolE", (int a, int b, int c), (a, b, c))
NET(int, h_sk_Close, "_ZN2nn6socket5CloseEi", (int s), (s))
NET(int, h_sk_Poll, "_ZN2nn6socket4PollEPNS0_6PollFdEmi", (void *f, unsigned long n, int t), (f, n, t))
NET(int, h_sk_Select, "_ZN2nn6socket6SelectEiPNS0_5FdSetES2_S2_PNS0_7TimeValE", (int n, void *r, void *w, void *e, void *t), (n, r, w, e, t))
NET(long, h_sk_RecvFrom, "_ZN2nn6socket8RecvFromEiPvmNS0_7MsgFlagEPNS0_8SockAddrEPj", (int s, void *b, unsigned long n, int f, void *a, unsigned *al), (s, b, n, f, a, al))
NET(int, h_nsk_Socket, "nnsocketSocket", (int a, int b, int c), (a, b, c))
NET(int, h_nsk_Bind, "nnsocketBind", (int s, const void *a, unsigned n), (s, a, n))
NET(int, h_nsk_Connect, "nnsocketConnect", (int s, const void *a, unsigned n), (s, a, n))
NET(int, h_nsk_Close, "nnsocketClose", (int s), (s))
NET(int, h_nsk_GetSockName, "nnsocketGetSockName", (int s, void *a, unsigned *n), (s, a, n))
NET(int, h_nsk_Fcntl, "nnsocketFcntl", (int s, int c, long a), (s, c, a))
NET(long, h_nsk_Recv, "nnsocketRecv", (int s, void *b, unsigned long n, int f), (s, b, n, f))
NET(long, h_nsk_Send, "nnsocketSend", (int s, const void *b, unsigned long n, int f), (s, b, n, f))
#endif

#ifdef HOOKS_MISC
extern const hle_force_ent pn_hle_misc_force[141];
#endif
