// Shared-folder saves (crates/rt-horizon/src/save_sync.rs) for the C of the tests, with the platform layer host_os/fs/save.rs gives them. DM_SAVE_SYNC empty or "0": no sync.
#pragma once
#include "plat/plat.h"
#include "../include/pn_rt_env.h"
#define SS_HASH 32
typedef struct { char hash[SS_HASH + 1]; int64_t saved; char title[24], device[64]; int files; } ss_meta;
typedef enum { SS_KEEP, SS_PULL, SS_PUSH } ss_way;
ss_way ss_decide(const char *local, const char *base, const char *remote, int64_t local_saved, int64_t remote_saved, int *both);
void save_sync_committed(void);
int save_sync_flush(int timeout_ms);

// Optional front-end file coordination: fetch 1 = copied, 0 = there is none, -1 = failed; store 1 = done. Without these the sender uses ordinary atomic file replacement.
int front_save_sync_fetch(const char *cloud, const char *local) __attribute__((weak));
int front_save_sync_store(const char *local, const char *cloud) __attribute__((weak));
int dm_fs_clone_committed(const char *dir, const char *to);   // the test's own: host_os/fs/save.rs has it under the locks of a Commit
static inline void ss_stamp(char *out) {
    time_t now = time(NULL); struct tm tm;
    if (localtime_r(&now, &tm)) strftime(out, 32, "%Y-%m-%d %H.%M.%S", &tm);
}
typedef struct {
    ssize_t (*get)(const char *, const char *, void *, size_t);
    int (*set)(const char *, const char *, const void *, size_t);
    void (*model)(char *, size_t);
    void (*init)(plat_sha256_t *);
    void (*update)(plat_sha256_t *, const void *, size_t);
    void (*finish)(uint8_t *, plat_sha256_t *);
    int (*clone_tree)(const char *, const char *), (*committed)(const char *, const char *);
    void (*recover)(const char *);
    int (*swap)(const char *, const char *), (*fetch)(const char *, const char *), (*store)(const char *, const char *);
    void (*stamp)(char *);
} ss_platform;
static const ss_platform ss_ops = {plat_getxattr, plat_setxattr, plat_device_model, plat_sha256_init, plat_sha256_update, plat_sha256_final,
    plat_clone_tree, dm_fs_clone_committed, plat_swap_recover, plat_rename_swap, front_save_sync_fetch, front_save_sync_store, ss_stamp};

int ss_scan_host(const char *, ss_meta *, const ss_platform *);
int ss_pack_host(const char *, const char *, const char *, ss_meta *, const ss_platform *);
int ss_read_host(const char *, const char *, ss_meta *, const ss_platform *);
void ss_mount_host(const char *, const char *, const char *, const ss_platform *);
int ss_exit_host(const char *, const char *, const char *, const ss_platform *);
static inline int ss_scan(const char *save, ss_meta *m) { return ss_scan_host(save, m, &ss_ops); }
static inline int ss_pack(const char *save, const char *title, const char *out, ss_meta *m) { return ss_pack_host(save, title, out, m, &ss_ops); }
static inline int ss_read(const char *file, const char *into, ss_meta *m) { return ss_read_host(file, into, m, &ss_ops); }
static inline void save_sync_mount(const char *save, const char *title) { ss_mount_host(save, title, pn_env_get("DM_SAVE_SYNC"), &ss_ops); }
static inline int save_sync_after_exit(const char *save, const char *title) { return ss_exit_host(save, title, pn_env_get("DM_SAVE_SYNC"), &ss_ops); }
