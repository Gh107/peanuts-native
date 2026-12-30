// Write-protect dirty-page tracking for guest memory: the names the C side uses for crates/rt-memory/src/dirty/, which says what each does
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "../../include/pn_memory.h"

void nvn_dirty_add_range(const void *mem, size_t size);   // A memory pool begins (the first call sets the tracker up and registers its hooks: rt-memory dirty/host.rs)
void nvn_dirty_fault_sites_tick(void);                    // DM_DIRTY_FAULT_SITES, once per prepared submission
int vka_dirty_chunk_skip(void);                           // DM_DIRTY_CHUNK
#define nvn_dirty_remove_range pn_mem_dirty_remove
#define nvn_dirty_protect pn_mem_dirty_protect
#define nvn_dirty_unprotect_unused pn_mem_dirty_unprotect_unused
#define nvn_dirty_hold pn_mem_dirty_hold
#define nvn_dirty_unhold pn_mem_dirty_unhold
#define nvn_dirty_release_all pn_mem_dirty_release_all
#define nvn_dirty_block_at_least pn_mem_dirty_block_at_least
#define nvn_dirty_block_bytes pn_mem_dirty_block_bytes
#define nvn_dirty_now pn_mem_dirty_now
#define nvn_dirty_since pn_mem_dirty_since
#define nvn_dirty_span pn_mem_dirty_span
#define nvn_dirty_since_span pn_mem_dirty_since_span
#define nvn_dirty_bounds_since pn_mem_dirty_bounds_since
#define nvn_dirty_stats pn_mem_dirty_stats
#define nvn_dirty_mp_stats pn_mem_dirty_mp_stats
#define nvn_dirty_mp_fail pn_mem_dirty_mp_fail
#define nvn_dirty_debug pn_mem_dirty_debug
