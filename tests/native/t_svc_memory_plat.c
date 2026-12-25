// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The platform layer hle_svc.c asks for (engine/host/plat/plat.h), plain on Linux, for tests/test_stack_region.py
#include <stddef.h>
#include <stdint.h>
#include <sys/mman.h>

void *plat_mem_reserve(size_t n) { void *p = mmap(NULL, n, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0); return p == MAP_FAILED ? NULL : p; }
void *plat_mem_reserve_shared(size_t n) { (void)n; return NULL; }
int plat_mem_alias_at(void *at, void *of, size_t n) { (void)at, (void)of, (void)n; return -1; }
void plat_mem_name_guest(void *p, size_t n) { (void)p, (void)n; }
void plat_icache_invalidate(void *p, size_t n) { (void)p, (void)n; }
int plat_maps_count(int *max) { if (max) *max = 65530; return 100; }
void plat_thread_stack(uint64_t *top, uint64_t *size) { *top = *size = 0; }
void *module_sym(void *m, const char *name) { (void)m, (void)name; return NULL; }
