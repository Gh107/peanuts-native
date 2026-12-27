// Shared image memory blocks (vka_imgmem.c): policy lives in rt-vk-backend texture/imgmem_plan.rs.
#include "vka.h"
#include <stdlib.h>
#include <stdio.h>
#include "../../include/pn_memory.h"
#include "../../include/pn_vk_backend.h"
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
#include "../../include/pn_gpu_hal.h"
#endif
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define IMEM_LIVE_BOOL(field, def) ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? (atomic_load_explicit(&l_->field, memory_order_relaxed) ? 1 : 0) : (def); })
#else
#define IMEM_LIVE_BOOL(field, def) (def)
#endif
#define UNIT 256ull
#define VKA_IMEM_MAX (4ull << 20)            // images of at least 4 MiB keep their own allocation
typedef struct iblock { struct iblock *next; VkDeviceMemory dm; uint32_t type, runs; uint8_t kind, draining; uint64_t failed_gen; PnMemExtents *free; } iblock;
static iblock *g_blocks[VK_MAX_MEMORY_TYPES];
static _Thread_local uint8_t g_next_kind;
static pthread_mutex_t g_imu = PTHREAD_MUTEX_INITIALIZER;
static int imem_zero_slack(void) { return pn_mem_pool_zero_slack(pn_mem_pool_ram_tier(pn_mem_total_mb_cached())); }
static uint64_t block_size(void) { return pn_imgmem_block_bytes(0, imem_zero_slack() != 0); }
void vka_imem_set_next_kind(uint8_t kind) { g_next_kind = kind; }
static struct { uint64_t blocks, runs, run_bytes, req_bytes, ded, ded_bytes, freed, fail, spare_hit; } S;
static int sharable(VkImage img, uint32_t type, const VkMemoryRequirements *mr) {
    if (!IMEM_LIVE_BOOL(imgmem, 1) || mr->size >= VKA_IMEM_MAX || mr->alignment > VKA_IMEM_MAX || type >= VK_MAX_MEMORY_TYPES || block_size() > V.max_alloc
        || !vk.vkGetImageMemoryRequirements2) return 0;
    VkMemoryDedicatedRequirements dr = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS};
    VkMemoryRequirements2 r2 = {VK_STRUCTURE_TYPE_MEMORY_REQUIREMENTS_2, &dr};
    VkImageMemoryRequirementsInfo2 ri = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_REQUIREMENTS_INFO_2, NULL, img};
    vk.vkGetImageMemoryRequirements2(V.dev, &ri, &r2);
    return !dr.prefersDedicatedAllocation && !dr.requiresDedicatedAllocation;
}
static void block_drop(iblock *b) {
    if (b->dm) vk.vkFreeMemory(V.dev, b->dm, NULL);
    pn_mem_ext_free(b->free);
    free(b);
}
static VkResult dedicated(VkImage img, uint32_t type, const VkMemoryRequirements *mr, vka_imem *m) {   // as before: one allocation for the image
    uint64_t cap = 0;
    VkDeviceMemory reused = mr->size >= VKA_IMEM_MAX ? (VkDeviceMemory)(uintptr_t)pn_imgmem_spare_acquire(type, mr->size, &cap) : VK_NULL_HANDLE;
    if (reused && !vk.vkBindImageMemory(V.dev, img, reused, 0)) {
        m->dm = reused; m->size = cap; m->units = type;
        pthread_mutex_lock(&g_imu); S.ded++; S.ded_bytes += cap; S.spare_hit++; pthread_mutex_unlock(&g_imu);
        return VK_SUCCESS;
    }
    if (reused) vk.vkFreeMemory(V.dev, reused, NULL);
    VkMemoryDedicatedAllocateInfo dai = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .image = img};
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = &dai, .allocationSize = mr->size, .memoryTypeIndex = type};
    VkResult r;
    if ((r = vk.vkAllocateMemory(V.dev, &ai, NULL, &m->dm))) { m->dm = VK_NULL_HANDLE; return r; }
    if ((r = vk.vkBindImageMemory(V.dev, img, m->dm, 0))) { vk.vkFreeMemory(V.dev, m->dm, NULL); m->dm = VK_NULL_HANDLE; return r; }
    m->size = mr->size;
    m->units = type;
    pthread_mutex_lock(&g_imu); S.ded++; S.ded_bytes += mr->size; pthread_mutex_unlock(&g_imu);
    return VK_SUCCESS;
}
static int take(iblock *b, uint32_t n, uint32_t al, uint8_t kind, const VkMemoryRequirements *mr, vka_imem *m) {   // n units of b (caller holds g_imu): 1, or 0 when they do not fit
    int64_t u = pn_mem_ext_alloc(b->free, n, al);
    if (u < 0) return 0;
    S.runs++; S.run_bytes += n * UNIT; S.req_bytes += mr->size;
    b->runs++;
    if (!b->kind && kind) b->kind = kind;
    m->dm = b->dm; m->off = (uint64_t)u * UNIT; m->blk = b; m->units = n; m->size = mr->size;
    return 1;
}
static int take_fullest(uint32_t type, uint32_t n, uint32_t al, uint8_t kind, const VkMemoryRequirements *mr, vka_imem *m) {
    PnImgBlockCand cands[64];
    iblock *ptrs[64];
    size_t cnt = 0;
    for (iblock *b = g_blocks[type]; b && cnt < 64; b = b->next) {
        ptrs[cnt] = b;
        cands[cnt] = (PnImgBlockCand){b, type, pn_mem_ext_units(b->free), pn_mem_ext_used(b->free), b->runs, b->kind, b->draining, 0, b->failed_gen};
        cnt++;
    }
    int idx = pn_imgmem_pick_block(cands, cnt, n, kind, 1, 1);
    if (idx >= 0 && take(ptrs[idx], n, al, kind, mr, m)) return 1;
    for (size_t i = 0; i < cnt; i++) if ((int)i != idx && !ptrs[i]->draining && take(ptrs[i], n, al, kind, mr, m)) return 1;
    return 0;
}
VkResult vka_imem_bind(VkImage img, uint32_t type, const VkMemoryRequirements *mr, vka_imem *m) {
    uint8_t kind = g_next_kind; g_next_kind = 0;
    memset(m, 0, sizeof *m);
    if (!sharable(img, type, mr)) return dedicated(img, type, mr, m);
    uint32_t n = (uint32_t)((mr->size + UNIT - 1) / UNIT), al = mr->alignment > UNIT ? (uint32_t)(mr->alignment / UNIT) : 1;
    if (al & (al - 1)) return dedicated(img, type, mr, m);   // (Vulkan alignments are powers of two)
    pthread_mutex_lock(&g_imu);
    int got = take_fullest(type, n, al, kind, mr, m);
    pthread_mutex_unlock(&g_imu);
    if (!got) {   // a new block, allocated without the lock; another thread may have added one meanwhile, which is tried first
        iblock *nb = calloc(1, sizeof *nb);
        const uint64_t size = block_size();
        VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = size, .memoryTypeIndex = type};
        int ok = nb && (nb->free = pn_mem_ext_new((uint32_t)(size / UNIT))) && !vk.vkAllocateMemory(V.dev, &ai, NULL, &nb->dm);
        if (nb && !ok) nb->dm = VK_NULL_HANDLE;
        pthread_mutex_lock(&g_imu);
        got = take_fullest(type, n, al, kind, mr, m);
        if (!got && ok) { nb->type = type; nb->next = g_blocks[type]; g_blocks[type] = nb; S.blocks++; got = take(nb, n, al, kind, mr, m); nb = NULL; }
        if (!ok) S.fail++;
        pthread_mutex_unlock(&g_imu);
        if (nb) { if (nb->dm) vk.vkFreeMemory(V.dev, nb->dm, NULL); pn_mem_ext_free(nb->free); free(nb); }   // not needed (another thread's block had room) or not allocated
        if (!got) return dedicated(img, type, mr, m);   // the block could not be allocated: this image as before
    }
    VkResult r;
    if ((r = vk.vkBindImageMemory(V.dev, img, m->dm, m->off))) { vka_imem_free(m); return r; }
    return VK_SUCCESS;
}
static PnMemZShare *Z;
static _Atomic uint64_t g_zbytes;
static int z_unref_locked(VkDeviceMemory dm, uint64_t sz) {
    int last = pn_mem_zshare_unref(Z, (uint64_t)(uintptr_t)dm);
    if (last == 1) atomic_fetch_sub_explicit(&g_zbytes, sz, memory_order_relaxed);
    return last;
}
VkResult vka_imem_bind_zero(VkImage img, uint32_t type, const VkMemoryRequirements *mr, const void *key, uint32_t klen, vka_imem *m, int *fresh) {
    memset(m, 0, sizeof *m); *fresh = 0;
    if (klen > PN_MEM_ZSHARE_KEY_MAX) return VK_ERROR_FEATURE_NOT_PRESENT;
    if (vk.vkGetImageMemoryRequirements2) {
        VkMemoryDedicatedRequirements dr = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS};
        VkMemoryRequirements2 r2 = {VK_STRUCTURE_TYPE_MEMORY_REQUIREMENTS_2, &dr};
        VkImageMemoryRequirementsInfo2 ri = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_REQUIREMENTS_INFO_2, NULL, img};
        vk.vkGetImageMemoryRequirements2(V.dev, &ri, &r2);
        if (dr.requiresDedicatedAllocation) return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    uint64_t zh = 0;
    pthread_mutex_lock(&g_imu);
    if (!Z) Z = pn_mem_zshare_new();
    int i = pn_mem_zshare_ref(Z, (const uint8_t *)key, klen, &zh);
    VkDeviceMemory dm = i >= 0 ? (VkDeviceMemory)(uintptr_t)zh : VK_NULL_HANDLE;
    pthread_mutex_unlock(&g_imu);
    VkResult r;
    if (i < 0) {   // the key's first image: its allocation (callers hold vka_tex.c's table lock, so no other image of the key comes meanwhile)
        VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr->size, .memoryTypeIndex = type};
        if ((r = vk.vkAllocateMemory(V.dev, &ai, NULL, &dm))) return r;
        if ((r = vk.vkBindImageMemory(V.dev, img, dm, 0))) { vk.vkFreeMemory(V.dev, dm, NULL); return r; }
        pthread_mutex_lock(&g_imu);
        int k = pn_mem_zshare_add(Z, (const uint8_t *)key, klen, (uint64_t)(uintptr_t)dm, mr->size);
        if (k >= 0) atomic_fetch_add_explicit(&g_zbytes, mr->size, memory_order_relaxed);
        pthread_mutex_unlock(&g_imu);
        if (k < 0) { m->dm = dm; return VK_SUCCESS; }   // no room in the table: the allocation is this image's own (size 0: freed outside the stats)
        *fresh = 1;
    } else if ((r = vk.vkBindImageMemory(V.dev, img, dm, 0))) {
        pthread_mutex_lock(&g_imu); int last = z_unref_locked(dm, mr->size); pthread_mutex_unlock(&g_imu);
        if (last == 1) vk.vkFreeMemory(V.dev, dm, NULL);
        return r;
    }
    m->dm = dm; m->size = mr->size; m->z = 1;
    return VK_SUCCESS;
}
static PnMemIfHeaps F;
static uint64_t g_fam_images, g_fam_saved, g_fam_zeroed, g_fam_own;   // (under g_imu) images bound to a family allocation they did not make and the bytes they would have taken; allocations zeroed whole; images cleared over their own extent
VkResult vka_imem_bind_fam(VkImage img, uint32_t type, const VkMemoryRequirements *mr, uint64_t cap, const void *key, uint32_t klen, vka_imem *m, int *fresh, uint64_t *grew) {
    memset(m, 0, sizeof *m); *fresh = 0; *grew = 0;
    if (klen > PN_MEM_IF_KEY_MAX) return VK_ERROR_FEATURE_NOT_PRESENT;
    if (vk.vkGetImageMemoryRequirements2) {
        VkMemoryDedicatedRequirements dr = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS};
        VkMemoryRequirements2 r2 = {VK_STRUCTURE_TYPE_MEMORY_REQUIREMENTS_2, &dr};
        VkImageMemoryRequirementsInfo2 ri = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_REQUIREMENTS_INFO_2, NULL, img};
        vk.vkGetImageMemoryRequirements2(V.dev, &ri, &r2);
        if (dr.requiresDedicatedAllocation) return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    pthread_mutex_lock(&g_imu);
    int i; uint64_t size; int plan = pn_mem_if_bind_plan(&F, (const uint8_t *)key, klen, mr->size, cap, &i, &size);
    VkDeviceMemory dm = plan == PN_MEM_IF_JOIN ? (VkDeviceMemory)(uintptr_t)F.e[i].h : VK_NULL_HANDLE;
    pthread_mutex_unlock(&g_imu);
    if (plan == PN_MEM_IF_FULL) return VK_ERROR_FEATURE_NOT_PRESENT;   // (the image's own memory, as before)
    VkResult r;
    if (plan == PN_MEM_IF_NEW) {   // the family's first image, or larger than its allocations (callers hold vka_tex.c's table lock, so no other image of the key comes meanwhile)
        VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = size, .memoryTypeIndex = type};
        if ((r = vk.vkAllocateMemory(V.dev, &ai, NULL, &dm))) return r;
        if ((r = vk.vkBindImageMemory(V.dev, img, dm, 0))) { vk.vkFreeMemory(V.dev, dm, NULL); return r; }
        VkBuffer zb = VK_NULL_HANDLE;
        VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size & ~3ull, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT, .sharingMode = VK_SHARING_MODE_EXCLUSIVE};
        if (bi.size && !vk.vkCreateBuffer(V.dev, &bi, NULL, &zb)) {
            VkMemoryRequirements br; vk.vkGetBufferMemoryRequirements(V.dev, zb, &br);
            if (!(br.memoryTypeBits >> type & 1) || br.size > size || vk.vkBindBufferMemory(V.dev, zb, dm, 0)) { vk.vkDestroyBuffer(V.dev, zb, NULL); zb = VK_NULL_HANDLE; }
        } else zb = VK_NULL_HANDLE;
        pthread_mutex_lock(&g_imu); int k = pn_mem_if_heap_add(&F, (const uint8_t *)key, klen, (uint64_t)(uintptr_t)dm, size); if (k >= 0) F.e[k].zb = (uint64_t)(uintptr_t)zb;
        if (k < 0) { S.ded++; S.ded_bytes += size; }   // (cannot happen: the plan saw room) the allocation is this image's own, counted as dedicated
        pthread_mutex_unlock(&g_imu);
        *grew = size;
        if (k < 0) { if (zb) vk.vkDestroyBuffer(V.dev, zb, NULL); m->dm = dm; m->size = size; return VK_SUCCESS; }
        *fresh = 1;
    } else if ((r = vk.vkBindImageMemory(V.dev, img, dm, 0))) {
        pthread_mutex_lock(&g_imu); pn_mem_if_bind_fail(&F, (uint64_t)(uintptr_t)dm); pthread_mutex_unlock(&g_imu);
        return r;
    } else { pthread_mutex_lock(&g_imu); g_fam_images++; g_fam_saved += mr->size; pthread_mutex_unlock(&g_imu); }
    m->dm = dm; m->size = mr->size; m->fam = 1;
    return VK_SUCCESS;
}
int vka_imem_fam_use(const vka_imem *m, VkBuffer *zb, uint64_t *zn) {
    *zb = VK_NULL_HANDLE; *zn = 0;
    pthread_mutex_lock(&g_imu);
    int i = pn_mem_if_heap_at(&F, (uint64_t)(uintptr_t)m->dm), u;
    uint64_t b = i >= 0 ? F.e[i].zb : 0;
    u = pn_mem_if_heap_use(&F, (uint64_t)(uintptr_t)m->dm, m->size, b != 0);
    if (u == PN_MEM_IF_USE_ALL) { *zb = (VkBuffer)(uintptr_t)b; *zn = F.e[i].size & ~3ull; g_fam_zeroed++; }
    else if (u == PN_MEM_IF_USE_OWN) g_fam_own++;
    pthread_mutex_unlock(&g_imu);
    return u;
}
uint64_t vka_imem_zbytes(void) { uint64_t b; pthread_mutex_lock(&g_imu); pn_mem_zshare_stats(Z, NULL, NULL, &b, NULL, NULL, NULL); b += F.bytes; pthread_mutex_unlock(&g_imu); return b; }
uint64_t vka_imem_zbytes_nolock(void) { return F.bytes + atomic_load_explicit(&g_zbytes, memory_order_relaxed); }   // (a log line's value, read without the lock)
void vka_imem_zowned(void) { pthread_mutex_lock(&g_imu); pn_mem_zshare_note_own(Z); pthread_mutex_unlock(&g_imu); }

void vka_imem_free(vka_imem *m) {
    if (!m->dm) return;
    if (m->fam) {   // a family allocation (vka_imem_bind_fam): freed with its last image
        uint64_t zb; pthread_mutex_lock(&g_imu); int last = pn_mem_if_heap_unref(&F, (uint64_t)(uintptr_t)m->dm, &zb); pthread_mutex_unlock(&g_imu);
        if (last < 0) VRED_ONCE("family image memory given back twice or never taken (left as it is)");
        if (last == 1) { if (zb) vk.vkDestroyBuffer(V.dev, (VkBuffer)(uintptr_t)zb, NULL); vk.vkFreeMemory(V.dev, m->dm, NULL); }
        memset(m, 0, sizeof *m); return;
    }
    if (m->z) {   // a zero-shared allocation: freed with its last image
        pthread_mutex_lock(&g_imu); int last = z_unref_locked(m->dm, m->size); pthread_mutex_unlock(&g_imu);
        if (last < 0) VRED_ONCE("zero-shared image memory given back twice or never taken (left as it is)");
        if (last == 1) vk.vkFreeMemory(V.dev, m->dm, NULL);
        memset(m, 0, sizeof *m); return;
    }
    if (!m->blk) {
        if (!(m->size >= VKA_IMEM_MAX && !imem_zero_slack() && pn_imgmem_spare_park((uint64_t)(uintptr_t)m->dm, m->units, m->size)))
            vk.vkFreeMemory(V.dev, m->dm, NULL);
        if (m->size) { pthread_mutex_lock(&g_imu); S.ded--; S.ded_bytes -= m->size; pthread_mutex_unlock(&g_imu); }
        memset(m, 0, sizeof *m); return;
    }
    iblock *b = m->blk, *gone = NULL;
    pthread_mutex_lock(&g_imu);
    int fr = pn_mem_ext_release(b->free, (uint32_t)(m->off / UNIT), m->units);
    if (fr == -2) VRED_ONCE("image memory block: units %llu+%u given back twice or never given (left as they are)", (unsigned long long)(m->off / UNIT), m->units);
    if (fr != -2) { S.runs--; S.run_bytes -= m->units * UNIT; S.req_bytes -= m->size; }
    if (fr != -2 && b->runs) b->runs--;
    if (pn_mem_ext_empty(b->free)) {
        b->kind = 0; b->draining = 0;
        int empties = 0; for (iblock *x = g_blocks[b->type]; x; x = x->next) empties += pn_mem_ext_empty(x->free);
        if (empties > 1 || imem_zero_slack()) {
            for (iblock **p = &g_blocks[b->type]; *p; p = &(*p)->next) if (*p == b) { *p = b->next; break; }
            gone = b; S.blocks--; S.freed++;
        }
    }
    pthread_mutex_unlock(&g_imu);
    if (gone) { vk.vkFreeMemory(V.dev, gone->dm, NULL); pn_mem_ext_free(gone->free); free(gone); }
    memset(m, 0, sizeof *m);
}
void vka_imem_trim(int drop_all_empty) {
    int drop_all = drop_all_empty != 0;
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
    if (!drop_all && pn_hal_live_cache_trim() >= 1) drop_all = 1;
#endif
    uint64_t sd;
    while ((sd = pn_imgmem_spare_drain_one())) vk.vkFreeMemory(V.dev, (VkDeviceMemory)(uintptr_t)sd, NULL);
    iblock *gone = NULL;
    pthread_mutex_lock(&g_imu);
    int zero_slack = drop_all || imem_zero_slack();
    for (uint32_t type = 0; type < VK_MAX_MEMORY_TYPES; type++) {
        int kept_empty = zero_slack;
        for (iblock **pp = &g_blocks[type]; *pp;) {
            iblock *b = *pp;
            if (pn_mem_ext_empty(b->free)) {
                if (!kept_empty) {
                    kept_empty = 1;
                    pp = &b->next;
                } else {
                    *pp = b->next;
                    b->next = gone;
                    gone = b;
                    S.blocks--;
                    S.freed++;
                }
            } else {
                pp = &b->next;
            }
        }
    }
    pthread_mutex_unlock(&g_imu);
    for (iblock *b = gone, *n; b; b = n) {
        n = b->next;
        block_drop(b);
    }
}
void vka_imem_stats(char *o, size_t n) {
    uint64_t zi = 0, za = 0, zb = 0, zs = 0, zmade = 0, zowned = 0;
    pthread_mutex_lock(&g_imu);
    pn_mem_zshare_stats(Z, &zi, &za, &zb, &zs, &zmade, &zowned);
    PnImgMemStats st = {block_size(), S.blocks, S.freed, S.req_bytes, S.runs, S.run_bytes, S.ded, S.ded_bytes, S.fail, S.spare_hit, zi, za, zb, zs, zmade, zowned, (uint64_t)F.n, F.bytes, g_fam_images, g_fam_saved, g_fam_zeroed, g_fam_own};
    pthread_mutex_unlock(&g_imu);
    pn_imgmem_stats_fmt(&st, o, n);
}
uint64_t vka_imem_allocations(void) {
    uint64_t za = 0; pthread_mutex_lock(&g_imu); pn_mem_zshare_stats(Z, NULL, &za, NULL, NULL, NULL, NULL);
    uint64_t c = S.blocks + S.ded + za + (uint64_t)F.n; pthread_mutex_unlock(&g_imu); return c; }
