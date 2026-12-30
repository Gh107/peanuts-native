// A package of a .nup file or a plaintext NSP as a RomFS image (peanuts-docs/development/android/NUP.md). crates/rt-horizon/src/nup_image.rs opens it and keeps
// its decompressed files. The host opens it from Rust (host_os/fs/image.rs); this is the same for the C of the tests (nsp_test, nsp_compare, nup_test).
#ifndef PN_NUP_IMAGE_H   // no #pragma once: nup_test compiles this file by itself
#define PN_NUP_IMAGE_H
#include <stdint.h>
#include <stdlib.h>
#include "../include/pn_rt_env.h"
#include "romfs_image.h"
#include "plat/plat.h"

#define IMG_ENT_ZSTD 4   // in memory only (a NUP image): a = the compressed file's number, for nup_z_get
#define NUP_NONE 0xFFFFFFFFu

struct ZSTD_DCtx_s; struct ZSTD_outBuffer_s; struct ZSTD_inBuffer_s;
typedef struct {
    size_t (*decompress)(void *dst, size_t dst_cap, const void *src, size_t src_size);
    unsigned (*is_error)(size_t code);
    const char *(*error_name)(size_t code);
    struct ZSTD_DCtx_s *(*new_stream)(void);
    size_t (*free_stream)(struct ZSTD_DCtx_s *);
    size_t (*stream)(struct ZSTD_DCtx_s *, struct ZSTD_outBuffer_s *, struct ZSTD_inBuffer_s *);
} nup_zstd;
typedef struct {
    void (*sha256)(const void *, size_t, uint8_t *);
    const nup_zstd *zstd;        // NULL: only raw files open
    uint64_t budget, disk_min;   // bytes the cache may hold; files of disk_min and more go to a temporary file (0: none)
    const char *temp;            // its folder, or NULL
} nup_platform;
// Android and tests link zstddeclib.c
#ifdef DM_NUP_ZSTD
size_t ZSTD_decompress(void *dst, size_t dst_cap, const void *src, size_t src_size);
unsigned ZSTD_isError(size_t code);
const char *ZSTD_getErrorName(size_t code);
struct ZSTD_DCtx_s *ZSTD_createDStream(void);
size_t ZSTD_freeDStream(struct ZSTD_DCtx_s *);
size_t ZSTD_decompressStream(struct ZSTD_DCtx_s *, struct ZSTD_outBuffer_s *, struct ZSTD_inBuffer_s *);
static const nup_zstd nup_zstd_fns = {ZSTD_decompress, ZSTD_isError, ZSTD_getErrorName, ZSTD_createDStream, ZSTD_freeDStream, ZSTD_decompressStream};
#define NUP_ZSTD (&nup_zstd_fns)
#else
#define NUP_ZSTD NULL
#endif

// What aux of a NUP image begins with: its compressed files, the cache's budget and the bytes in it, the decompressions so far, "<file> package <selector>"
typedef struct { uint64_t nz, budget, held, ndec; char what[160]; } nup_aux;

int nup_split(const char *spec, char *file, size_t fn, char *sel, size_t sn);   // 1 for a .nup or .nsp spec, its selector without a trailing /romfs
int nup_is_spec(const char *spec);
int nup_fd_spec(const char *file, int *fd);   // fd:<n>/<name>, a file the launcher opened: 1 with *fd, 0 for a path, -1 with EBADF for a closed descriptor
romfs_img *nup_image_open_host(const char *spec, const nup_platform *, char *why, size_t wn);
// NULL with errno (EINVAL for a file that is not a valid NUP or a selector naming no package) and a reason in why
static inline romfs_img *nup_image_open(const char *spec, char *why, size_t wn) {
    const char *cache = pn_env_get("DM_NUP_CACHE_MB"), *disk = pn_env_get("DM_NUP_DISK_MB");   // (disk: a fraction of a MiB in the unit test)
    const nup_platform p = {plat_sha256, NUP_ZSTD, (uint64_t)(cache && *cache ? atoll(cache) : 128) << 20,
                            (uint64_t)((disk && *disk ? strtod(disk, NULL) : 64) * 1048576.0), pn_env_get("TMPDIR")};
    return nup_image_open_host(spec, &p, why, wn);
}
// Pins the decompressed file until nup_z_put; callers at the same time share one decompression. NULL with errno and a reason in why.
const uint8_t *nup_z_get(romfs_img *m, uint64_t zi, char *why, size_t wn);
void nup_z_put(romfs_img *m, uint64_t zi);
// Up to cap bytes of a package's metadata record (type 2: control.nacp); its full size, or -1 without one
int64_t nup_meta_record(const char *spec, unsigned type, void *out, size_t cap);

#ifdef PN_NUP_PROVIDER
#include "../peanuts/peanuts_nsp.h"
// The companion shares the host's image implementation. Signature order matches rt-companion/src/nup.rs.
const struct pn_nup_ops {
    __typeof__(&nup_split) split;
    __typeof__(&nup_image_open) open;
    __typeof__(&romfs_image_close) close;
    __typeof__(&romfs_image_read) read;
    __typeof__(&nup_z_get) pin;
    __typeof__(&nup_z_put) unpin;
    __typeof__(&pn_nsp_is_spec) is_dump;
    __typeof__(&pn_nsp_open) dump_open;
    __typeof__(&pn_nsp_describe) describe;
    __typeof__(&pn_nsp_read) dump_read;
} pn_nup_images = {nup_split, nup_image_open, romfs_image_close, romfs_image_read, nup_z_get, nup_z_put,
                   pn_nsp_is_spec, pn_nsp_open, pn_nsp_describe, pn_nsp_read};
#endif
#endif
