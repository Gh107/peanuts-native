// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What copying a texture's storage into its image uses of the replay (generate.py): upload batches, the CPU's writes and a page table, real ones for the Rust and
// the same by hand for the C, and the content of every copy from scratch (stubs.c)
#include <sys/mman.h>
#ifndef NEW
#include "vka_gwrows.h"
#endif
static int nan_on;
static struct { int upload_mt_bcn, mem_lifetime; } hal = {1};
static int vka_nan_on(void) { return nan_on; }
static const typeof(hal) *vka_hal_get(void) { return &hal; }
static _Thread_local int vka_scr_up;
static uint64_t open_batch = 0x500, batches_sent, points;
static int vka_up_is_open(VkCommandBuffer cb) { return (uintptr_t)cb == open_batch; }
static void vka_up_flush(void) { put(100); put64(open_batch); batches_sent++; open_batch = 0; }
static VkCommandBuffer vka_up_begin(void) { put(101); if (batches_sent % 31 == 7) return NULL; if (!open_batch) open_batch = 0x500 + batches_sent % 64; return (VkCommandBuffer)(uintptr_t)open_batch; }
#ifdef NEW   // the way back into the storage (tests/c_writes): not asked for here
static _Atomic int vka_rb_track;
enum { VKA_WB_LEVELS_LOST };
static _Atomic uint64_t vka_swbcn_n[1];
static uint64_t vka_addr_run(uint64_t addr, uint64_t n, VkBuffer *buf, VkDeviceSize *off) { return 0; }
static void gpb_pool_need(const void *at, uint64_t n, const char *why) { abort(); }
static void rb_written_locked(vka_img *im) { abort(); }
static int vka_shadow_on(void) { return 0; }
static int vka_gate_pending(void) { return 0; }
#endif
static VkCommandBuffer vka_rp_cb(void) { return batches_sent % 3 ? (VkCommandBuffer)0x40 : NULL; }
static VkCommandBuffer vka_up_point(VkCommandBuffer cb) {
    put(102); put64((uintptr_t)cb);
    if (++points % 397 == 0) return NULL;
    if (points % 41 || !vka_up_is_open(cb)) return cb;
    vka_up_flush();
    return vka_up_begin();
}
static void vka_up_stats(uint64_t *n, uint64_t *waits, double *ms) { if (n) *n = batches_sent; }
static uint8_t tile_state[1 << 16];
static uint8_t *tile_of(vks_img *s, uint32_t lv, uint32_t ly, uint32_t x, uint32_t y) { return &tile_state[(((uintptr_t)s * 31 + lv) * 31 + ly * 7919 + y * 257 + x) & 0xffff]; }
static int vks_tile(vks_img *s, uint32_t lv, uint32_t ly, uint32_t x, uint32_t y, int want) {
    put(103); put(lv); put(ly); put(x); put(y); put((uint32_t)want);
    return *tile_of(s, lv, ly, x, y) = want && (x * 7 + y * 3 + ly) % 19 != 4;   // now and then there is no memory for one
}
static int vks_tile_bound(vks_img *s, uint32_t lv, uint32_t ly, uint32_t x, uint32_t y) { return *tile_of(s, lv, ly, x, y); }
// The game's memory: textures and the physical pages of a sparse pool, and what the CPU wrote of it when
enum { HEAP = 12 << 20, VIRTUAL = 64 << 20 };
static uint8_t *heap;
static pool_t heap_pool, paged;
#ifdef NEW
#define now_written pn_mem_dirty_now
#define now_mapped pn_mem_vp_generation
static void cpu_writes(uint8_t *p, size_t n) { pn_mem_dirty_protect(p, n); pn_mem_dirty_before_write(p, n); }
static const void *span_of(const uint8_t *p, size_t n) { return pn_mem_dirty_span(p, n); }
static void map_pages(uint64_t to, int64_t from, uint64_t n) {
    PnNvnMappingRequest r = {from < 0 ? NULL : &heap_pool, from < 0 ? 0 : from, (int64_t)to, n};
    pn_mem_vp_map(&paged, &r, 1);
}
static int skips(void) { return 1; }
static void game_memory(void) {
    PnMemDirtySetup setup = {.skip_chunks = skips};
    pn_mem_dirty_start(&setup);
    pn_mem_dirty_add(heap, HEAP);
    pn_mem_vp_reserve(&paged, 1 << 20);
}
#else
static uint64_t clock_now = 1, written_at[HEAP >> 12], mapped_now, mapped_at[VIRTUAL >> 12];
static uint8_t *page_of[VIRTUAL >> 12];
static uint64_t now_written(void) { return clock_now; }
static uint64_t now_mapped(void) { return mapped_now; }
static void cpu_writes(uint8_t *p, size_t n) { clock_now++; for (size_t i = (size_t)(p - heap) >> 12; i <= (size_t)(p + n - 1 - heap) >> 12; i++) written_at[i] = clock_now; }
static const void *span_of(const uint8_t *p, size_t n) { return heap; }
static void map_pages(uint64_t to, int64_t from, uint64_t n) {
    static uint8_t leaf[VIRTUAL >> 21];   // the table has 2 MiB at a time, from the first page mapped there
    mapped_now++;
    for (uint64_t i = 0; i < n >> 12; i++) if (leaf[(to >> 21) + ((to >> 12 & 511) + i >> 9)] |= from >= 0) page_of[(to >> 12) + i] = from < 0 ? NULL : heap + from + (i << 12), mapped_at[(to >> 12) + i] = mapped_now;
}
static void game_memory(void) { paged.mem = mmap(NULL, VIRTUAL, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0); }
static int nvn_dirty_since_span(const void *span, const void *p, size_t n, uint64_t stamp) {
    for (size_t i = (size_t)((uint8_t *)p - heap) >> 12; n && i <= (size_t)((uint8_t *)p + n - 1 - heap) >> 12; i++) if (written_at[i] > stamp) return 1;
    return 0;
}
static int nvn_sparse_since(const void *pool, uint64_t a, uint64_t n, uint64_t gen, uint64_t stamp) {
    uint64_t at = a - (uintptr_t)paged.mem;
    for (uint64_t i = at >> 12; i << 12 < at + n && i < VIRTUAL >> 12; i++) if (mapped_at[i] > gen || (page_of[i] && nvn_dirty_since_span(heap, page_of[i], 4096, stamp))) return 1;
    return 0;
}
static int paged_any(uint64_t a, uint64_t n) {
    uint64_t at = a - (uintptr_t)paged.mem;
    for (uint64_t i = at >> 12; i << 12 < at + n && i < VIRTUAL >> 12; i++) if (page_of[i]) return 1;
    return 0;
}
static uint64_t paged_copy(uint8_t *to, uint64_t a, uint64_t n) {
    uint64_t at = a - (uintptr_t)paged.mem, missing = 0;
    for (uint64_t i = 0, k; i < n; i += k) {
        uint8_t *page = page_of[at + i >> 12];
        k = 4096 - (at + i & 4095);
        if (k > n - i) k = n - i;
        if (page) memcpy(to + i, page + (at + i & 4095), k); else memset(to + i, 0, k), missing += k;
    }
    return missing;
}
#define nvn_sparse_any(pool, a, n) ((pool) == (const void *)&paged ? paged_any(a, n) : nvn_sparse_any(pool, a, n))
#define nvn_sparse_copy(pool, to, a, n) ((pool) == (const void *)&paged ? paged_copy(to, a, n) : nvn_sparse_copy(pool, to, a, n))
#endif
#define nvn_dirty_now now_written
static void nvn_dirty_protect(const void *p, size_t n) {}
static void img_edges_take(vka_img *im) {}
static uint8_t *unmapped_content(const tex_t *t) { return NULL; }
static uint64_t g_rows_up;
static _Atomic uint64_t g_up_bytes;
static int demoted;   // what the C does when nothing could be encoded is not part of this
#ifdef NEW
static void astc_demote_fill_locked(vka_img *im, VkCommandBuffer cb, const char *why, VkImage oi, VkFormat ovk, VkImageUsageFlags ou, int oin);
#endif
static int astc_demote_locked(vka_img *im, VkCommandBuffer cb, const char *why, int will_reupload, uint32_t extra_flags, int bl_pool, VkImage *old_img_out, VkFormat *old_vk_out,
                              VkImageUsageFlags *old_usage_out, int *old_inited_out) { demoted++; return 0; }
#ifndef NEW
static const char *tex_temp_dir_or(const char *fallback) { const char *dir = getenv("DM_TEMP"); return dir ? dir : fallback; }
#define TEX_LIVE_U32(f, def) ((uint32_t)LIVE(f))
#define TEX_DBG_BIT_NANSCAN_DUMP (UINT64_C(1) << 32)
#undef TEX_DBG_ON   // (the first uses are done with theirs)
#define TEX_DBG_ON(bit) ((LIVE(debug_flags) & (bit)) != 0)
#endif
