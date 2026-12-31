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

#ifdef HOOKS_HID
extern const hle_force_ent pn_hle_hid_force[41], pn_hle_hid_motion_force[15], pn_hle_hid_vibration_force[11];
SERVICE(pn_hle_hid_force, void, h_hid_SetIds, "_ZN2nn3hid22SetSupportedNpadIdTypeEPKjm", (const uint32_t *ids, uint64_t n), (ids, n))
SERVICE(pn_hle_hid_force, void, h_hid_SetStyles, "_ZN2nn3hid24SetSupportedNpadStyleSetENS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE", (uint32_t styles), (styles))
SERVICE(pn_hle_hid_force, uint32_t, h_hid_GetStyle, "_ZN2nn3hid15GetNpadStyleSetERKj", (const uint32_t *id), (id))
SERVICE(pn_hle_hid_force, void, h_hid_StateFullKey, "_ZN2nn3hid12GetNpadStateEPNS0_16NpadFullKeyStateERKj", (PnNpadState *s, const uint32_t *id), (s, id))
SERVICE(pn_hle_hid_force, void, h_hid_StateHandheld, "_ZN2nn3hid12GetNpadStateEPNS0_17NpadHandheldStateERKj", (PnNpadState *s, const uint32_t *id), (s, id))
SERVICE(pn_hle_hid_force, void, h_hid_StateJoyRight, "_ZN2nn3hid12GetNpadStateEPNS0_17NpadJoyRightStateERKj", (PnNpadState *s, const uint32_t *id), (s, id))
SERVICE(pn_hle_hid_force, void, h_hid_HoldType, "_ZN2nn3hid18SetNpadJoyHoldTypeENS0_15NpadJoyHoldTypeE", (int hold), (hold))
SERVICE(pn_hle_hid_force, void, h_hid_Disconnect, "_ZN2nn3hid14DisconnectNpadERKj", (const uint32_t *id), (id))
SERVICE(pn_hle_hid_force, void, h_hid_BindStyleEv, "_ZN2nn3hid27BindNpadStyleSetUpdateEventERKjPNS_2os15SystemEventTypeENS3_14EventClearModeE", (const uint32_t *id, void *ev, int clear), (id, ev, clear))
SERVICE(pn_hle_hid_motion_force, int, h_hid_SixStates, "_ZN2nn3hid22GetSixAxisSensorStatesEPNS0_18SixAxisSensorStateEiRKNS0_19SixAxisSensorHandleE", (PnSixAxisState *out, int n, const uint32_t *h), (out, n, h))
SERVICE(pn_hle_hid_vibration_force, int, h_hid_VibHandles, "_ZN2nn3hid25GetVibrationDeviceHandlesEPNS0_21VibrationDeviceHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE", (uint32_t *h, int n, const uint32_t *id, uint32_t style), (h, n, id, style))
SERVICE(pn_hle_hid_vibration_force, void, h_hid_VibInfo, "_ZN2nn3hid22GetVibrationDeviceInfoEPNS0_19VibrationDeviceInfoERKNS0_21VibrationDeviceHandleE", (uint32_t *info, const uint32_t *h), (info, h))
SERVICE(pn_hle_hid_vibration_force, unsigned, h_hid_VibMounted, "_ZN2nn3hid24IsVibrationDeviceMountedERKNS0_21VibrationDeviceHandleE", (const uint32_t *h), (h))
SERVICE(pn_hle_hid_vibration_force, void, h_hid_SendVib, "_ZN2nn3hid18SendVibrationValueERKNS0_21VibrationDeviceHandleERKNS0_14VibrationValueE", (const uint32_t *h, const PnVibration *v), (h, v))
SERVICE(pn_hle_hid_vibration_force, void, h_hid_VibActual, "_ZN2nn3hid23GetActualVibrationValueEPNS0_14VibrationValueERKNS0_21VibrationDeviceHandleE", (PnVibration *v, const uint32_t *h), (v, h))
#endif

#ifdef HOOKS_OE
extern const hle_force_ent pn_hle_oe_force[62];
SERVICE(pn_hle_oe_force, unsigned, h_oe_TryPopMsg, "_ZN2nn2oe25TryPopNotificationMessageEPj", (uint32_t *msg), (msg))
SERVICE(pn_hle_oe_force, uint32_t, h_oe_PopMsg, "_ZN2nn2oe22PopNotificationMessageEv", (void), ())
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

#ifdef HOOKS_FS
extern const hle_force_ent pn_hle_fs_force[77];
enum { RES_PATH_NOT_FOUND = 0x202, RES_PATH_EXISTS = 0x402, RES_DIR_NOT_EMPTY = 0x1002, RES_MOUNT_NAME_EXISTS = 0x7802, RES_TARGET_NOT_FOUND = 0x7D402, RES_INVALID_MOUNT_NAME = 0x2F6202 };
enum { MODE_READ = 1, MODE_WRITE = 2, MODE_APPEND = 4, ENT_DIR = 0, ENT_FILE = 1, DIRMODE_DIR = 1, DIRMODE_FILE = 2, MAX_MOUNT = 512 };
typedef struct { char name[0x301]; uint8_t pad0[3]; int8_t type; uint8_t pad1[3]; int64_t size; } DirectoryEntry;
#define FH_IN(h) ((uint64_t)(h) >> 4)   // the host's handle: a descriptor, or an entry of an image
void pn_hz_host_os_init(const char *env, uint64_t program, const char *title, const char *subst); int dm_fs_save_busy(void), dm_aoc_usable(int index);
void pn_test_fs_restart(void); int pn_test_fs_paths_free(void), pn_test_fs_entries(void); uint64_t pn_test_fs_commits(void);   // (host_os/fs/for_tests.rs)
#define FS(ret, cname, mangled, params, args) SERVICE(pn_hle_fs_force, ret, cname, mangled, params, args)
FS(Result, h_fs_QueryRomCache, "_ZN2nn2fs22QueryMountRomCacheSizeEPm", (size_t *out), (out))
FS(Result, h_fs_MountRom, "_ZN2nn2fs8MountRomEPKcPvm", (const char *name, void *cache, size_t sz), (name, cache, sz))
FS(Result, h_fs_MountRomIdx, "_ZN2nn2fs8MountRomEPKciPvm", (const char *name, int idx, void *cache, size_t sz), (name, idx, cache, sz))
FS(Result, h_fs_QueryRomCacheIdx, "_ZN2nn2fs22QueryMountRomCacheSizeEPmi", (size_t *out, int idx), (out, idx))
FS(Result, h_fs_QueryAocCache, "_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmi", (size_t *out, int index), (out, index))
FS(Result, h_fs_MountAoc, "_ZN2nn2fs17MountAddOnContentEPKciPvm", (const char *name, int index, void *cache, size_t sz), (name, index, cache, sz))
FS(Result, h_fs_QuerySysDataCache, "_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_3ncm12SystemDataIdE", (size_t *out, uint64_t id), (out, id))
FS(Result, h_fs_MountSysData, "_ZN2nn2fs15MountSystemDataEPKcNS_3ncm12SystemDataIdEPvm", (const char *name, uint64_t id, void *cache, size_t sz), (name, id, cache, sz))
FS(int, h_fs_IsMounted, "_ZN2nn2fs9IsMountedEPKc", (const char *name), (name))
FS(int, h_fs_IsPathMounted, "_ZN2nn2fs13IsPathMountedEPKc", (const char *path), (path))
FS(Result, h_fs_GetPathLengthMax, "_ZN2nn2fs16GetPathLengthMaxEPmPKc", (uint64_t *out, const char *path), (out, path))
FS(Result, h_fs_GetEntryNameLengthMax, "_ZN2nn2fs21GetEntryNameLengthMaxEPmPKc", (uint64_t *out, const char *path), (out, path))
FS(Result, h_fs_GetUtf16PathLengthMax, "_ZN2nn2fs21GetUtf16PathLengthMaxEPbPmPKc", (uint8_t *limited, uint64_t *out, const char *path), (limited, out, path))
FS(Result, h_fs_GetUtf16EntryNameLengthMax, "_ZN2nn2fs26GetUtf16EntryNameLengthMaxEPbPmPKc", (uint8_t *limited, uint64_t *out, const char *path), (limited, out, path))
FS(Result, h_fs_MountSdDebug, "_ZN2nn2fs19MountSdCardForDebugEPKc", (const char *name), (name))
FS(Result, h_fs_MountSd, "_ZN2nn2fs11MountSdCardEPKc", (const char *name), (name))
FS(Result, h_fs_MountTemp, "_ZN2nn2fs21MountTemporaryStorageEPKc", (const char *name), (name))
FS(Result, h_fs_MountRamDisk, "_ZN2nn2fs12MountRamDiskEPKcPvm", (const char *name, void *buffer, size_t size), (name, buffer, size))
FS(Result, h_fs_OpenCacheList, "_ZN2nn2fs20OpenCacheStorageListEPNS0_22CacheStorageListHandleE", (void *h), (h))
FS(Result, h_fs_ReadCacheList, "_ZN2nn2fs20ReadCacheStorageListEPiPNS0_16CacheStorageInfoENS0_22CacheStorageListHandleEi", (int *n, void *info, uint64_t h, int max), (n, info, h, max))
FS(void, h_fs_CloseCacheList, "_ZN2nn2fs21CloseCacheStorageListENS0_22CacheStorageListHandleE", (uint64_t h), (h))
FS(Result, h_fs_CreateCache, "_ZN2nn2fs18CreateCacheStorageEill", (int index, int64_t size, int64_t journal), (index, size, journal))
FS(Result, h_fs_MountCache, "_ZN2nn2fs17MountCacheStorageEPKci", (const char *name, int index), (name, index))
FS(Result, h_fs_MountCache0, "_ZN2nn2fs17MountCacheStorageEPKc", (const char *name), (name))
FS(Result, h_fs_SaveSize, "_ZN2nn2fs15GetSaveDataSizeEPlS1_RKNS_7account3UidE", (int64_t *size, int64_t *journal, const void *uid), (size, journal, uid))
FS(Result, h_fs_SaveSizeMax, "_ZN2nn2fs18GetSaveDataSizeMaxEPlS1_", (int64_t *size, int64_t *journal), (size, journal))
FS(Result, h_fs_CacheMax, "_ZN2nn2fs18GetCacheStorageMaxEPiPl", (int *index_max, int64_t *size_max), (index_max, size_max))
FS(Result, h_fs_CacheSize, "_ZN2nn2fs19GetCacheStorageSizeEPlS1_i", (int64_t *size, int64_t *journal, int index), (size, journal, index))
FS(Result, h_fs_FreeSpace, "_ZN2nn2fs16GetFreeSpaceSizeEPlPKc", (int64_t *out, const char *path), (out, path))
FS(Result, h_fs_ExtendSave, "_ZN2nn2fs14ExtendSaveDataERKNS_7account3UidEll", (const void *uid, int64_t size, int64_t journal), (uid, size, journal))
FS(Result, h_fs_EnsureSave, "_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE", (const void *uid), (uid))
FS(int, h_fs_SaveExisting, "_ZN2nn2fs18IsSaveDataExistingENS_13ApplicationIdERKNS_7account3UidE", (uint64_t app, const void *uid), (app, uid))
FS(Result, h_fs_MountSaveRO, "_ZN2nn2fs21MountSaveDataReadOnlyEPKcNS_13ApplicationIdERKNS_7account3UidE", (const char *name, uint64_t app, const void *uid), (name, app, uid))
FS(Result, h_fs_MountSave, "_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE", (const char *name, const void *uid), (name, uid))
FS(Result, h_fs_MountDeviceSave, "_ZN2nn2fs19MountDeviceSaveDataEPKc", (const char *name), (name))
FS(Result, h_fs_DeviceSaveSize, "_ZN2nn2fs21GetDeviceSaveDataSizeEPlS1_", (int64_t *size, int64_t *journal), (size, journal))
FS(Result, h_fs_ExtendDeviceSave, "_ZN2nn2fs20ExtendDeviceSaveDataEll", (int64_t size, int64_t journal), (size, journal))
FS(Result, h_fs_RestoreFlag, "_ZN2nn2fs22GetSaveDataRestoreFlagEPbPKc", (uint8_t *out, const char *name), (out, name))
FS(Result, h_fs_Commit, "_ZN2nn2fs6CommitEPKc", (const char *name), (name))
FS(Result, h_fs_CommitList, "_ZN2nn2fs6CommitEPKPKci", (const char *const *names, int count), (names, count))
FS(Result, h_fs_CommitOpt, "_ZN2nn2fs6CommitEPKcRKNS0_12CommitOptionE", (const char *name, const void *opt), (name, opt))
FS(Result, h_fs_CommitSaveData, "_ZN2nn2fs14CommitSaveDataEPKc", (const char *name), (name))
FS(void, h_fs_Unmount, "_ZN2nn2fs7UnmountEPKc", (const char *name), (name))
FS(Result, h_fs_OpenFile, "_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci", (uint64_t *out, const char *path, int mode), (out, path, mode))
FS(Result, h_fs_ReadFile, "_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm", (size_t *out, uint64_t h, int64_t off, void *buf, size_t sz), (out, h, off, buf, sz))
FS(Result, h_fs_WriteFile, "_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE", (uint64_t h, int64_t off, const void *buf, size_t sz, const void *opt), (h, off, buf, sz, opt))
FS(Result, h_fs_GetFileSize, "_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE", (int64_t *out, uint64_t h), (out, h))
FS(Result, h_fs_SetFileSize, "_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl", (uint64_t h, int64_t sz), (h, sz))
FS(Result, h_fs_FlushFile, "_ZN2nn2fs9FlushFileENS0_10FileHandleE", (uint64_t h), (h))
FS(void, h_fs_CloseFile, "_ZN2nn2fs9CloseFileENS0_10FileHandleE", (uint64_t h), (h))
FS(int, h_fs_GetFileOpenMode, "_ZN2nn2fs15GetFileOpenModeENS0_10FileHandleE", (uint64_t h), (h))
FS(Result, h_fs_CreateFile, "_ZN2nn2fs10CreateFileEPKcl", (const char *path, int64_t sz), (path, sz))
FS(Result, h_fs_DeleteFile, "_ZN2nn2fs10DeleteFileEPKc", (const char *path), (path))
FS(Result, h_fs_CreateDirectory, "_ZN2nn2fs15CreateDirectoryEPKc", (const char *path), (path))
FS(Result, h_fs_DeleteCache, "_ZN2nn2fs18DeleteCacheStorageEi", (int index), (index))
FS(Result, h_fs_DeleteDirRec, "_ZN2nn2fs26DeleteDirectoryRecursivelyEPKc", (const char *path), (path))
FS(Result, h_fs_CleanDirRec, "_ZN2nn2fs25CleanDirectoryRecursivelyEPKc", (const char *path), (path))
FS(void, h_fs_EnableGlobalCache, "_ZN2nn2fs25EnableGlobalFileDataCacheEPvm", (void *buf, size_t sz), (buf, sz))
FS(Result, h_fs_EnableFileCache, "_ZN2nn2fs29EnableIndividualFileDataCacheEPKcPvm", (const char *path, void *buf, size_t sz), (path, buf, sz))
FS(void, h_fs_DisableFileCache, "_ZN2nn2fs30DisableIndividualFileDataCacheEPKc", (const char *path), (path))
FS(void, h_fs_DisableGlobalCache, "_ZN2nn2fs26DisableGlobalFileDataCacheEv", (void), ())
FS(Result, h_fs_DeleteDir, "_ZN2nn2fs15DeleteDirectoryEPKc", (const char *path), (path))
FS(Result, h_fs_RenameFile, "_ZN2nn2fs10RenameFileEPKcS2_", (const char *from, const char *to), (from, to))
FS(Result, h_fs_RenameDir, "_ZN2nn2fs15RenameDirectoryEPKcS2_", (const char *from, const char *to), (from, to))
FS(Result, h_fs_GetEntryType, "_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc", (int32_t *out, const char *path), (out, path))
FS(Result, h_fs_OpenDirectory, "_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci", (uint64_t *out, const char *path, int mode), (out, path, mode))
FS(Result, h_fs_ReadDirectory, "_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl", (int64_t *count, DirectoryEntry *ents, uint64_t hh, int64_t max), (count, ents, hh, max))
FS(void, h_fs_CloseDirectory, "_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE", (uint64_t hh), (hh))
FS(Result, h_fs_MountRom1, "_ZN2nn2fs8MountRomEPKc", (const char *name), (name))
FS(Result, h_fs_ReadFileExact, "_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm", (uint64_t h, int64_t off, void *buf, size_t sz), (h, off, buf, sz))
FS(Result, h_fs_ReadFileOpt, "_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvmRKNS0_10ReadOptionE", (size_t *out, uint64_t h, int64_t off, void *buf, size_t sz, const void *opt), (out, h, off, buf, sz, opt))
FS(Result, h_fs_ReadFileExactOpt, "_ZN2nn2fs8ReadFileENS0_10FileHandleElPvmRKNS0_10ReadOptionE", (uint64_t h, int64_t off, void *buf, size_t sz, const void *opt), (h, off, buf, sz, opt))
FS(Result, h_fs_DirCount, "_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE", (int64_t *out, uint64_t hh), (out, hh))
FS(unsigned, h_fs_SaveExists, "_ZN2nn2fs18IsSaveDataExistingERKNS_7account3UidE", (const void *uid), (uid))
FS(void, h_fs_SetPrio, "_ZN2nn2fs26SetPriorityOnCurrentThreadENS0_8PriorityE", (int prio), (prio))
FS(unsigned, h_fs_AccessLogMask, "_ZN2nn2fs6detail18IsEnabledAccessLogEj", (unsigned mask), (mask))
FS(unsigned, h_fs_AccessLog, "_ZN2nn2fs6detail18IsEnabledAccessLogEv", (void), ())
#endif
