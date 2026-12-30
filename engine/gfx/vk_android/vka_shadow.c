// SPDX-License-Identifier: GPL-3.0-only
// ShadowBufferPool for GPUs without VK_EXT_map_memory_placed or fd_alias: crates/rt-vk-backend/src/memory/shadow.rs, by the replay's names. Here are the switch (each
// call costs one load while the pool is off), its live controls and what it is given.
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_hal.h"
#include "vka_fd_alias.h"
#include "../nvn/nvn_dirty.h"
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define SH_LIVE(f) (vka_rt_live() ? (int)atomic_load_explicit(&vka_rt_live()->f, memory_order_relaxed) : -1)
#else
#define SH_LIVE(f) (-1)
#endif

static atomic_int g_shadow_active;
int vka_shadow_on(void) { return atomic_load_explicit(&g_shadow_active, memory_order_relaxed); }
void vka_shadow_init(void) {
    int on = vka_hal_mem_strategy() == VKA_MEM_SHADOW;
    if (on) {
        PnVkbShadowHost h = {
            .device = vka_seg_device(&vk, V.pd, V.dev, &V.memp, V.guest_type, V.bda, 0),
            .flush = (PnVkbFn)vk.vkFlushMappedMemoryRanges,
            .invalidate = (PnVkbFn)vk.vkInvalidateMappedMemoryRanges,
            .atom = V.props.limits.nonCoherentAtomSize,
            .guest_unmapped = dm_guest_unmapped,
            .guest_read = dm_guest_read_mapped,
            .guest_write = dm_guest_write_prepare,
        };
        pn_vkb_shadow_start(&h);
    }
    if (!atomic_exchange_explicit(&g_shadow_active, on, memory_order_release) && on) VLOG("shadow buffer pool: active (coherent host-visible slabs)");
}
int vka_dirty_chunk_skip(void) {   // DM_DIRTY_CHUNK for rt-memory dirty/host.rs's checks (a weak default there answers 0 without the replay)
    int v = SH_LIVE(dirty_chunk);
    return v >= 0 ? v != 0 : vka_hal_dirty_chunk();
}
int vka_shadow_alloc(uintptr_t lo, uintptr_t hi, VkBuffer *buf, VkDeviceMemory *mem, VkDeviceAddress *bda, uint8_t **mapped_out) {
    int v = SH_LIVE(shadow_cached);
    PnVkbShadowSeg s;
    if (!pn_vkb_shadow_alloc(lo, hi, v >= 0 ? v != 0 : vka_hal_shadow_cached(), &s)) return 0;
    *buf = (VkBuffer)(uintptr_t)s.buffer;
    *mem = (VkDeviceMemory)(uintptr_t)s.memory;
    if (bda) *bda = s.address;
    *mapped_out = s.mapped;
    return 1;
}
void vka_shadow_free_seg(uintptr_t lo, uintptr_t hi, VkBuffer buf, VkDeviceMemory mem, uint8_t *mapped, int waited) {
    (void)mapped;
    pn_vkb_shadow_free(lo, hi, (uint64_t)(uintptr_t)buf, (uint64_t)(uintptr_t)mem, waited != 0);
}
void vka_shadow_begin_sub(void) { if (vka_shadow_on()) pn_vkb_shadow_begin(); }
void vka_shadow_note_read(uint64_t addr, uint64_t len) { if (vka_shadow_on()) pn_vkb_shadow_read(addr, len); }
void vka_shadow_note_read_all(void) {
    if (vka_shadow_on()) pn_vkb_shadow_read_all();
}
void vka_shadow_note_write(uint64_t addr, uint64_t len) {   // (called whether the pool is on or not)
    if (g_diag & PN_VKB_DIAG_ACCESS) pn_vkb_overlap_write(addr, len);
    if (vka_shadow_on()) pn_vkb_shadow_write(addr, len);
}
void vka_shadow_note_store(uint64_t addr, uint64_t len) {   // (as well: a shader's writes, which may leave out any of it)
    if (g_diag & PN_VKB_DIAG_ACCESS) pn_vkb_overlap_write(addr, len);
    if (vka_shadow_on()) pn_vkb_shadow_store(addr, len);
}
void vka_shadow_sync_pre(void) { if (vka_shadow_on()) pn_vkb_shadow_sync(vka_done()); }
void vka_shadow_mark_pending(uint64_t pending_fence) { if (vka_shadow_on()) pn_vkb_shadow_mark(pending_fence); }
int vka_shadow_commit(uint64_t fence) { return vka_shadow_on() && pn_vkb_shadow_commit(fence); }
void vka_shadow_discard(void) { if (vka_shadow_on()) pn_vkb_shadow_discard(); }
void vka_shadow_sync_post(uint64_t fence) { if (vka_shadow_on() && !vka_hung()) pn_vkb_shadow_done(fence); }   // (a lost GPU left them half written)
void vka_shadow_cap_prepare(void) { if (vka_shadow_on()) pn_vkb_shadow_capture(vka_done()); }
const uint8_t *vka_shadow_cap_page(uintptr_t addr, size_t len) { return vka_shadow_on() ? pn_vkb_shadow_page(addr, len) : NULL; }
void vka_shadow_replay_reset(void) { if (vka_shadow_on()) pn_vkb_shadow_reset(); }
void vka_shadow_stats(uint64_t *slabs, uint64_t *sync_calls, uint64_t *fast_skips, uint64_t *pages_copied, uint64_t *hot_chunks, uint64_t *ns) {
    PnVkbShadowStats s;
    pn_vkb_shadow_stats(&s);
    *slabs = s.slabs;
    *sync_calls = s.syncs;
    *fast_skips = s.skipped;
    *pages_copied = s.pages;
    *hot_chunks = s.hot_chunks;
    *ns = s.ns;
}
#endif
