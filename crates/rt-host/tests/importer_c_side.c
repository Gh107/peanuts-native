// SPDX-License-Identifier: GPL-3.0-only
// The C functions the importer's one Rust object calls (nx_zip.rs; engine/peanuts/import/nx_nca.c has them), for the comparisons that link that object for
// another of its modules and never open a zip. Weak: a comparison with its own keeps it.
#include <stdlib.h>
#include "../../../engine/peanuts/import/nx_internal.h"

__attribute__((weak)) void nx_err(const char *fmt, ...) { (void)fmt; abort(); }
__attribute__((weak)) int nx_file_size(int fd, const char *path, uint64_t *size) { (void)fd, (void)path, (void)size; abort(); }
__attribute__((weak)) int nx_pread_all(int fd, void *buf, size_t n, uint64_t off) { (void)fd, (void)buf, (void)n, (void)off; abort(); }
