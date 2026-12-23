// Image memory: small images share 64 MiB blocks instead of a VkDeviceMemory each (peanuts-docs/development/android/PORTING.md, NVN → Vulkan replay, Textures).
// Every image had a dedicated allocation of its own. Beside the placed pool segments (vka_mem.c) that runs into the device's maxMemoryAllocationCount: Mario Kart World's
// image allocations all failed from about 2,300 images on (beside 1,732 segments, "-2; 262 MiB in images", small images too), and Donkey Kong Bananza keeps about 7,200.
// The count problem is thousands of small images, so only an image under VKA_IMEM_MAX (4 MiB) whose memory requirements neither require nor prefer a dedicated allocation
// (VkMemoryDedicatedRequirements) takes space in a block of its memory type: exactly the 256-byte units its size needs, at its alignment, first fit (pn_mem_ext_*). Larger
// images, the ones the driver wants dedicated, every image with DM_VK_IMGMEM=0, and an image whose block could not be allocated keep a dedicated allocation as before.
// Only optimal-tiling images live in the blocks, so bufferImageGranularity (which separates linear from optimal resources) does not apply between them.
// Memory overhead: block space no image uses is committed memory too (the "free in blocks" of the stats line), which matters to a game near the low-memory killer (Donkey Kong
// Bananza: 8.07 GB RSS, killed at about 9.2 GB); an earlier version rounded every image up to a power of two (a third more for mipped textures, up to half for 8-16 MiB ones).
// Lifetime: as before, an image's memory is given back in pn_vkb_tex_image_destroy, which runs once the GPU is done with the image (vka_after), after vkDestroyImage. A block with no image
// left is freed, except one empty block a memory type keeps for the next images. The 64 MiB vkAllocateMemory runs outside the lock (other threads' allocations and frees go on).
// Large never-written GPU-content images instead alias one zeroed allocation per create info (vka_imem_bind_zero; vka_tex.c "Zero-shared images")
#include "vka.h"
#include <stdlib.h>
#include <stdio.h>
#include "../../include/pn_memory.h"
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
#define BLOCK (64ull << 20)
#define VKA_IMEM_MAX (4ull << 20)            // images of at least 4 MiB keep their own allocation
typedef struct iblock { struct iblock *next; VkDeviceMemory dm; uint32_t type; PnMemExtents *free; } iblock;
static iblock *g_blocks[VK_MAX_MEMORY_TYPES];
static pthread_mutex_t g_imu = PTHREAD_MUTEX_INITIALIZER;
// Low-memory (< 6 GiB) zero-slack policy: release empty 64 MiB blocks instead of parking one per memory type.
static int imem_zero_slack(void) {
    static _Atomic int cached = -1;
    int v = atomic_load_explicit(&cached, memory_order_relaxed);
    if (v >= 0) return v;
    long long kb = 0;
    FILE *mf = fopen("/proc/meminfo", "re");
    char ml[128];
    while (mf && fgets(ml, sizeof ml, mf))
        if (sscanf(ml, "MemTotal: %lld kB", &kb) == 1) break;
    if (mf) fclose(mf);
    int zs = pn_mem_pool_zero_slack(pn_mem_pool_ram_tier(kb > 0 ? (uint64_t)(kb / 1024) : 0)) ? 1 : 0;
    atomic_store_explicit(&cached, zs, memory_order_relaxed);
    return zs;
}
// Stats (under g_imu): blocks, images in blocks (count, units' bytes, the images' own sizes), dedicated allocations (count, bytes), blocks freed, block allocations that failed
static struct { uint64_t blocks, runs, run_bytes, req_bytes, ded, ded_bytes, freed, fail; } S;
// Shared memory for the image (it fits a block): 1, or 0 (a dedicated allocation)
static int sharable(VkImage img, uint32_t type, const VkMemoryRequirements *mr) {
    if (!IMEM_LIVE_BOOL(imgmem, 1) || mr->size >= VKA_IMEM_MAX || mr->alignment > VKA_IMEM_MAX || type >= VK_MAX_MEMORY_TYPES || BLOCK > V.max_alloc
        || !vk.vkGetImageMemoryRequirements2) return 0;
    VkMemoryDedicatedRequirements dr = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS};
    VkMemoryRequirements2 r2 = {VK_STRUCTURE_TYPE_MEMORY_REQUIREMENTS_2, &dr};
    VkImageMemoryRequirementsInfo2 ri = {VK_STRUCTURE_TYPE_IMAGE_MEMORY_REQUIREMENTS_INFO_2, NULL, img};
    vk.vkGetImageMemoryRequirements2(V.dev, &ri, &r2);
    return !dr.prefersDedicatedAllocation && !dr.requiresDedicatedAllocation;
}
static VkResult dedicated(VkImage img, uint32_t type, const VkMemoryRequirements *mr, vka_imem *m) {   // as before: one allocation for the image
    VkMemoryDedicatedAllocateInfo dai = {VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .image = img};
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = &dai, .allocationSize = mr->size, .memoryTypeIndex = type};
    VkResult r;
    if ((r = vk.vkAllocateMemory(V.dev, &ai, NULL, &m->dm))) { m->dm = VK_NULL_HANDLE; return r; }
    if ((r = vk.vkBindImageMemory(V.dev, img, m->dm, 0))) { vk.vkFreeMemory(V.dev, m->dm, NULL); m->dm = VK_NULL_HANDLE; return r; }
    m->size = mr->size;
    pthread_mutex_lock(&g_imu); S.ded++; S.ded_bytes += mr->size; pthread_mutex_unlock(&g_imu);
    return VK_SUCCESS;
}
static int take(iblock *b, uint32_t n, uint32_t al, const VkMemoryRequirements *mr, vka_imem *m) {   // n units of b (caller holds g_imu): 1, or 0 when they do not fit
    int64_t u = pn_mem_ext_alloc(b->free, n, al);
    if (u < 0) return 0;
    S.runs++; S.run_bytes += n * UNIT; S.req_bytes += mr->size;
    m->dm = b->dm; m->off = (uint64_t)u * UNIT; m->blk = b; m->units = n; m->size = mr->size;
    return 1;
}
// The image's memory (type: the memory type the caller picked from mr's memoryTypeBits): space in a block, or a dedicated allocation as before; bound to the image.
// VK_SUCCESS, or the Vulkan error with nothing allocated
VkResult vka_imem_bind(VkImage img, uint32_t type, const VkMemoryRequirements *mr, vka_imem *m) {
    memset(m, 0, sizeof *m);
    if (!sharable(img, type, mr)) return dedicated(img, type, mr, m);
    uint32_t n = (uint32_t)((mr->size + UNIT - 1) / UNIT), al = mr->alignment > UNIT ? (uint32_t)(mr->alignment / UNIT) : 1;
    if (al & (al - 1)) return dedicated(img, type, mr, m);   // (Vulkan alignments are powers of two)
    pthread_mutex_lock(&g_imu);
    int got = 0;
    for (iblock *b = g_blocks[type]; b && !got; b = b->next) got = take(b, n, al, mr, m);
    pthread_mutex_unlock(&g_imu);
    if (!got) {   // a new block, allocated without the lock; another thread may have added one meanwhile, which is tried first
        iblock *nb = calloc(1, sizeof *nb);
        VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = BLOCK, .memoryTypeIndex = type};
        int ok = nb && (nb->free = pn_mem_ext_new((uint32_t)(BLOCK / UNIT))) && !vk.vkAllocateMemory(V.dev, &ai, NULL, &nb->dm);
        if (nb && !ok) nb->dm = VK_NULL_HANDLE;
        pthread_mutex_lock(&g_imu);
        for (iblock *b = g_blocks[type]; b && !got; b = b->next) got = take(b, n, al, mr, m);
        if (!got && ok) { nb->type = type; nb->next = g_blocks[type]; g_blocks[type] = nb; S.blocks++; got = take(nb, n, al, mr, m); nb = NULL; }
        if (!ok) S.fail++;
        pthread_mutex_unlock(&g_imu);
        if (nb) { if (nb->dm) vk.vkFreeMemory(V.dev, nb->dm, NULL); pn_mem_ext_free(nb->free); free(nb); }   // not needed (another thread's block had room) or not allocated
        if (!got) return dedicated(img, type, mr, m);   // the block could not be allocated: this image as before
    }
    VkResult r;
    if ((r = vk.vkBindImageMemory(V.dev, img, m->dm, m->off))) { vka_imem_free(m); return r; }
    return VK_SUCCESS;
}
// Zero-shared memory (pn_mem_zshare_*; vka_tex.c "Zero-shared images"): the image is bound at offset 0 of the allocation its key names, made (size mr->size, type) at the key's
// first image. *fresh: 1 when this call made it (the caller counts its bytes once). VK_SUCCESS, or the Vulkan error with nothing bound (the caller binds the image as before).
// An image the driver requires a dedicated allocation for is refused (VK_ERROR_FEATURE_NOT_PRESENT): a dedicated allocation names one image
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
// Image families (pn_memory.h; rt-vk-backend images.rs, DM_VK_IMG_FAMILY): the image is bound at offset 0 of an allocation of its family key that holds mr->size bytes,
// or of a new one of cap bytes (cap >= mr->size: the family's largest declared description). *fresh: 1 when this call made it; *grew: the bytes this call allocated (the
// caller's vka_mem_grew). The allocation is zeroed whole at the first use of any of its images (vka_imem_fam_use), through a buffer over it made here.
// VK_SUCCESS, or the Vulkan error with nothing bound (the caller binds the image as before). An image the driver requires a dedicated allocation for is refused, as for
// zero-shared memory, and so is one whose key has no room in the table (decided before anything is allocated)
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
        // the buffer the allocation is zeroed through at its first use (none: each image is cleared over its own extent where it reaches past the bytes cleared)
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
// A family image's first use (vka_tex.c img_first_use): PN_MEM_IF_USE_ALL with the buffer and bytes to zero (the whole allocation), PN_MEM_IF_USE_OWN or PN_MEM_IF_USE_KEEP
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
// bytes of the zero-shared and family allocations (each counted once, not by its images)
uint64_t vka_imem_zbytes(void) { uint64_t b; pthread_mutex_lock(&g_imu); pn_mem_zshare_stats(Z, NULL, NULL, &b, NULL, NULL, NULL); b += F.bytes; pthread_mutex_unlock(&g_imu); return b; }
uint64_t vka_imem_zbytes_nolock(void) { return F.bytes + atomic_load_explicit(&g_zbytes, memory_order_relaxed); }   // (a log line's value, read without the lock)
void vka_imem_zowned(void) { pthread_mutex_lock(&g_imu); pn_mem_zshare_note_own(Z); pthread_mutex_unlock(&g_imu); }

// The memory back (after vkDestroyImage of the image bound to it, once the GPU is done with it)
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
        vk.vkFreeMemory(V.dev, m->dm, NULL);
        if (m->size) { pthread_mutex_lock(&g_imu); S.ded--; S.ded_bytes -= m->size; pthread_mutex_unlock(&g_imu); }   // (size 0: an allocation made elsewhere, vka_framegen.c)
        memset(m, 0, sizeof *m); return;
    }
    iblock *b = m->blk, *gone = NULL;
    pthread_mutex_lock(&g_imu);
    int fr = pn_mem_ext_release(b->free, (uint32_t)(m->off / UNIT), m->units);
    if (fr == -2) VRED_ONCE("image memory block: units %llu+%u given back twice or never given (left as they are)", (unsigned long long)(m->off / UNIT), m->units);
    if (fr != -2) { S.runs--; S.run_bytes -= m->units * UNIT; S.req_bytes -= m->size; }   // a bad free was never a run
    if (pn_mem_ext_empty(b->free)) {   // freed unless it is the memory type's only empty block (or always in zero-slack mode)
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
        vk.vkFreeMemory(V.dev, b->dm, NULL);
        pn_mem_ext_free(b->free);
        free(b);
    }
}
// For the stats line: the blocks, the bytes the images in them take, what rounding to units and the blocks' free space leave unused, the dedicated allocations
void vka_imem_stats(char *o, size_t n) {
    pthread_mutex_lock(&g_imu);
    snprintf(o, n, "image memory: %llu blocks (%.0f MiB, %llu freed), used %.1f MiB by %llu images (wasted %.2f MiB rounding to units, %.1f MiB free in blocks), %llu dedicated (%.0f MiB)",
             (unsigned long long)S.blocks, S.blocks * (double)BLOCK / 1048576.0, (unsigned long long)S.freed, S.req_bytes / 1048576.0, (unsigned long long)S.runs,
             (S.run_bytes - S.req_bytes) / 1048576.0, (S.blocks * (double)BLOCK - S.run_bytes) / 1048576.0, (unsigned long long)S.ded, S.ded_bytes / 1048576.0);
    if (S.fail) { size_t l = strlen(o); snprintf(o + l, n - l, "; %llu block allocations failed (those images dedicated)", (unsigned long long)S.fail); }
    uint64_t zi, za, zb, zs, zmade, zowned; pn_mem_zshare_stats(Z, &zi, &za, &zb, &zs, &zmade, &zowned);
    if (zmade) { size_t l = strlen(o);
        snprintf(o + l, n - l, "; zero-shared: %llu images in %llu allocations (%.0f MiB, %.0f MiB saved), %llu made their own", (unsigned long long)zi, (unsigned long long)za, zb / 1048576.0, zs / 1048576.0, (unsigned long long)zowned); }
    if (F.n || g_fam_images) { size_t l = strlen(o);   // image families (DM_VK_IMG_FAMILY): the A/B's figures
        snprintf(o + l, n - l, "; image families: %d allocations (%.0f MiB), %llu images bound to one they did not make (%.0f MiB they would have taken), %llu allocations zeroed whole, %llu images cleared over their own extent", F.n, F.bytes / 1048576.0,
                 (unsigned long long)g_fam_images, g_fam_saved / 1048576.0, (unsigned long long)g_fam_zeroed, (unsigned long long)g_fam_own); }
    pthread_mutex_unlock(&g_imu);
}
uint64_t vka_imem_allocations(void) {
    uint64_t za = 0; pthread_mutex_lock(&g_imu); pn_mem_zshare_stats(Z, NULL, &za, NULL, NULL, NULL, NULL);
    uint64_t c = S.blocks + S.ded + za + (uint64_t)F.n; pthread_mutex_unlock(&g_imu); return c; }
