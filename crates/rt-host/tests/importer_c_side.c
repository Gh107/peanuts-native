// SPDX-License-Identifier: GPL-3.0-only
// The C functions the importer's one Rust object calls (nx_zip.rs, nx_verify.rs, nx_ncz.rs; the importer's C and zstd have them), for the comparisons that
// link that object for another of its modules. Weak: a comparison with its own keeps it.
#include <pthread.h>
#include <stddef.h>
#include <stdlib.h>
#include "../../../engine/peanuts/import/nximport.h"
#include "../../../engine/peanuts/import/nx_internal.h"

__attribute__((weak)) void nx_err(const char *fmt, ...) { (void)fmt; abort(); }
__attribute__((weak)) const char *nximport_last_error(void) { abort(); }
__attribute__((weak)) int nx_file_size(int fd, const char *path, uint64_t *size) { (void)fd, (void)path, (void)size; abort(); }
__attribute__((weak)) int nx_pread_all(int fd, void *buf, size_t n, uint64_t off) { (void)fd, (void)buf, (void)n, (void)off; abort(); }
__attribute__((weak)) int nx_sec_read_unchecked(NxNca *n, int s, uint64_t off, void *buf, size_t len) { (void)n, (void)s, (void)off, (void)buf, (void)len; abort(); }

// what nx_ncz.rs takes for granted of the C it shares: the same on every 64-bit system the importer runs on
_Static_assert(sizeof(NxStore) == 32 && offsetof(NxStore, plain) == 16 && offsetof(NxStore, unit_end) == 24, "nx_ncz.rs Store");
_Static_assert(offsetof(NxEntry, off) == 256 && offsetof(NxEntry, size) == 264 && offsetof(NxContainer, path) == 4, "nx_ncz.rs Entry, Container");
_Static_assert(sizeof(pthread_mutex_t) <= 64 && sizeof(pthread_cond_t) <= 64 && sizeof(pthread_t) == 8, "nx_ncz.rs Pthread");

// what only nx_ncz.rs calls
__attribute__((weak)) _Atomic int nx_stop;
#define NONE(name) __attribute__((weak)) void name(void); void name(void) { abort(); }
NONE(nx_pwrite_all) NONE(nx_threads)
NONE(ZSTD_createDCtx) NONE(ZSTD_freeDCtx) NONE(ZSTD_DCtx_setParameter) NONE(ZSTD_decompressDCtx) NONE(ZSTD_decompressStream)
NONE(ZSTD_isError) NONE(ZSTD_getErrorName) NONE(ZSTD_getErrorCode)
