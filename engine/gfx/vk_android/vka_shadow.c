// ShadowBufferPool: host-visible VkBuffer backing with dirty-page chunk tracking
// for GPUs without VK_EXT_map_memory_placed or fd_alias. Slabs are coherent, or host-cached
// without coherence (DM_VK_SHADOW_CACHED): then CPU writes are flushed and CPU reads invalidated.
#if defined(__ANDROID__) || defined(VKA_SHADOW_HOST_TEST)
#include "vka_hal.h"
#include "../nvn/nvn_dirty.h"
#include "../../include/pn_vk_backend.h"
#if defined(__ANDROID__) && !defined(VKA_SHADOW_HOST_TEST)
#include "vka.h"
uint64_t now_ns(void);
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#endif
#else
typedef struct {
    PFN_vkCreateBuffer vkCreateBuffer;
    PFN_vkDestroyBuffer vkDestroyBuffer;
    PFN_vkGetBufferMemoryRequirements vkGetBufferMemoryRequirements;
    PFN_vkAllocateMemory vkAllocateMemory;
    PFN_vkFreeMemory vkFreeMemory;
    PFN_vkBindBufferMemory vkBindBufferMemory;
    PFN_vkMapMemory vkMapMemory;
    PFN_vkUnmapMemory vkUnmapMemory;
    PFN_vkGetBufferDeviceAddress vkGetBufferDeviceAddress;
    PFN_vkFlushMappedMemoryRanges vkFlushMappedMemoryRanges;
    PFN_vkInvalidateMappedMemoryRanges vkInvalidateMappedMemoryRanges;
} vka_shadow_test_vk_t;
typedef struct {
    VkDevice dev;
    uint32_t guest_type;
    int bda;
    VkPhysicalDeviceProperties props;
    VkPhysicalDeviceMemoryProperties memp;
} vka_shadow_test_V_t;
extern vka_shadow_test_vk_t vk;
extern vka_shadow_test_V_t V;
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags req, VkMemoryPropertyFlags pref);
uint64_t vka_done(void);
#define VLOG(...) ((void)0)
#define VRED(...) ((void)0)
#include <time.h>
static uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }
#endif

#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

uint64_t dm_guest_unmapped(uintptr_t addr, size_t len);
uint64_t dm_guest_read_mapped(void *dst, uintptr_t a, size_t n);
void dm_guest_write_prepare(void *addr, size_t len);

enum {
    SH_CHUNK_PAGES = 64u,
    SH_CHUNK_SHIFT = 6u,
    SH_CHUNK_BYTES = 64u << 12,
    SH_HOT_THRESH = 4u,
    SH_COOL_THRESH = 60u,
};

typedef struct {
    uint64_t stamp;
    uint64_t sync_epoch;
    uint64_t active_mask;
    uint64_t synced_mask;
    uint64_t max_gpu_fence;
    uint16_t hot_streak;
    uint16_t clean_streak;
    uint8_t hot;
    uint8_t prot_ok;
    uint8_t has_new_active;
    uint8_t synced_all;
} sh_chunk_t;

typedef struct {
    uintptr_t lo, hi;
    uint8_t *shadow;
    VkDeviceMemory mem;
    VkDeviceSize alloc_size;
    uint8_t noncoh;   // host-cached, not coherent: flush CPU writes, invalidate before CPU reads
    uint32_t npages;
    uint32_t nchunks;
    sh_chunk_t *chunks;
    uint64_t *gpu_fence;
    const void *dirty_span;
    uint64_t last_clean_clock;
    uint64_t span_check_epoch;
    uint32_t n_hot;
    uint8_t has_active;
    uint8_t sync_all;
    uint8_t all_prot;
    uint8_t has_new_active;
} sh_slab_t;

typedef struct {
    uint64_t addr;
    uint64_t len;
} sh_write_t;

typedef struct {
    uint64_t fence;
    uint64_t addr;
    uint64_t len;
} sh_inflight_t;

static atomic_int g_shadow_active;
static pthread_mutex_t g_shmu = PTHREAD_MUTEX_INITIALIZER;

static sh_slab_t *g_slabs;
static int g_nslabs, g_slabcap;

static sh_write_t *g_rec;
static int g_nrec, g_reccap;

static sh_inflight_t *g_fly;
static int g_nfly, g_flycap;

static VkMappedMemoryRange *g_flush;   // CPU writes of this sync_pre to non-coherent slabs, flushed once at its end
static int g_nflush, g_flushcap;

static uint64_t g_sub_epoch = 1;
static uint64_t g_stat_sync_calls;
static uint64_t g_stat_sync_ns;   // time spent in vka_shadow_sync_pre (wall clock under the lock), for the per-frame statistics (vka_perf.c)
static uint64_t g_stat_fast_skips;
static uint64_t g_stat_pages_copied;

void vka_shadow_init(void) {
    int on = (vka_hal_mem_strategy() == VKA_MEM_SHADOW);
    int prev = atomic_exchange_explicit(&g_shadow_active, on, memory_order_release);
    if (on && !prev) {
        VLOG("shadow buffer pool: active (coherent host-visible slabs)");
    }
}

int vka_shadow_on(void) {
    return atomic_load_explicit(&g_shadow_active, memory_order_relaxed);
}

void vka_shadow_begin_sub(void) {
    if (!vka_shadow_on()) return;
    pthread_mutex_lock(&g_shmu);
    g_sub_epoch++;
    pthread_mutex_unlock(&g_shmu);
}

static void copy_guest_to_shadow(uint8_t *dst, uintptr_t addr, size_t len) {
    if (!len) return;
    if (!dm_guest_unmapped(addr, (uint64_t)len)) {
        memcpy(dst, (const void *)addr, len);
    } else {
        dm_guest_read_mapped(dst, addr, len);
    }
}

static void copy_shadow_to_guest(uintptr_t addr, const uint8_t *src, size_t len) {
    if (!len) return;
    if (!dm_guest_unmapped(addr, (uint64_t)len)) {
        memcpy((void *)addr, src, len);
        return;
    }
    for (size_t done = 0; done < len;) {
        uintptr_t p = addr + done;
        uintptr_t pg_end = (p & ~(uintptr_t)4095) + 4096;
        size_t chunk = pg_end - p;
        if (chunk > len - done) chunk = len - done;
        if (!dm_guest_unmapped(p & ~(uintptr_t)4095, 4096)) {
            memcpy((void *)p, src + done, chunk);
        }
        done += chunk;
    }
}

static int shadow_cached_wanted(void) {
#if defined(__ANDROID__) && !defined(VKA_SHADOW_HOST_TEST) && defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *l = vka_rt_live();
    int v = l ? (int)atomic_load_explicit(&l->shadow_cached, memory_order_relaxed) : -1;
    if (v >= 0) return v != 0;
#endif
    return vka_hal_shadow_cached();
}

// DM_DIRTY_CHUNK for nvn_dirty.c's checks (a weak default there answers 0 without the replay)
int vka_dirty_chunk_skip(void) {
#if defined(__ANDROID__) && !defined(VKA_SHADOW_HOST_TEST) && defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *l = vka_rt_live();
    int v = l ? (int)atomic_load_explicit(&l->dirty_chunk, memory_order_relaxed) : -1;
    if (v >= 0) return v != 0;
#endif
    return vka_hal_dirty_chunk();
}

// The rounding Vulkan asks of flush and invalidate ranges: offset and size in whole atoms, or up to the end.
static VkMappedMemoryRange sh_range(const sh_slab_t *s, size_t off, size_t len) {
    VkDeviceSize atom = V.props.limits.nonCoherentAtomSize ? V.props.limits.nonCoherentAtomSize : 1u;
    VkDeviceSize lo = (VkDeviceSize)off / atom * atom;
    VkDeviceSize hi = ((VkDeviceSize)off + len + atom - 1u) / atom * atom;
    return (VkMappedMemoryRange){
        .sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
        .memory = s->mem,
        .offset = lo,
        .size = hi >= s->alloc_size ? VK_WHOLE_SIZE : hi - lo,
    };
}

static void flush_queued_locked(void) {
    if (!g_nflush) return;
    VkResult r = vk.vkFlushMappedMemoryRanges(V.dev, (uint32_t)g_nflush, g_flush);
    if (r != VK_SUCCESS) VRED("shadow pool: vkFlushMappedMemoryRanges %d (%d ranges)", r, g_nflush);
    g_nflush = 0;
}

static void queue_flush_locked(const sh_slab_t *s, size_t off, size_t len) {
    VkMappedMemoryRange r = sh_range(s, off, len);
    if (g_nflush) {
        VkMappedMemoryRange *p = &g_flush[g_nflush - 1];
        if (p->memory == r.memory && r.offset >= p->offset && (p->size == VK_WHOLE_SIZE || r.offset <= p->offset + p->size)) {
            if (p->size != VK_WHOLE_SIZE) {
                VkDeviceSize pe = p->offset + p->size, re = r.offset + r.size;
                p->size = r.size == VK_WHOLE_SIZE ? VK_WHOLE_SIZE : (re > pe ? re : pe) - p->offset;
            }
            return;
        }
    }
    if (g_nflush == g_flushcap) {
        int ncap = g_flushcap ? g_flushcap * 2 : 64;
        VkMappedMemoryRange *nf = realloc(g_flush, (size_t)ncap * sizeof *nf);
        if (!nf) {   // no room to batch: this write must still reach the GPU
            flush_queued_locked();
            VkResult res = vk.vkFlushMappedMemoryRanges(V.dev, 1, &r);
            if (res != VK_SUCCESS) VRED("shadow pool: vkFlushMappedMemoryRanges %d", res);
            return;
        }
        g_flush = nf;
        g_flushcap = ncap;
    }
    g_flush[g_nflush++] = r;
}

static uint32_t pick_shadow_mem_type(uint32_t type_bits, int cached) {
    VkMemoryPropertyFlags hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    if (cached) {   // CPU reads of GPU results crawl through uncached memory; a cached type without coherence costs a flush and an invalidate
        VkMemoryPropertyFlags hc = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, dl = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
        uint32_t t = vka_mem_type(type_bits, hc | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | dl, 0);
        if (t == UINT32_MAX) t = vka_mem_type(type_bits, hc | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
        if (t == UINT32_MAX) t = vka_mem_type(type_bits, hc | dl, 0);
        if (t == UINT32_MAX) t = vka_mem_type(type_bits, hc, 0);
        if (t != UINT32_MAX) return t;
    }
    if (V.guest_type != UINT32_MAX && ((type_bits >> V.guest_type) & 1u)) return V.guest_type;
    uint32_t t = vka_mem_type(type_bits, hv | VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0);
    if (t == UINT32_MAX) t = vka_mem_type(type_bits, hv | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0);
    if (t == UINT32_MAX) t = vka_mem_type(type_bits, hv, 0);
    return t;
}

int vka_shadow_alloc(uintptr_t lo, uintptr_t hi, VkBuffer *buf, VkDeviceMemory *mem, VkDeviceAddress *bda, uint8_t **mapped_out) {
    if (hi <= lo) return 0;
    VkDeviceSize n = (VkDeviceSize)(hi - lo);
    VkBufferCreateInfo bi = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = n,
        .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT |
                 VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
                 VK_BUFFER_USAGE_INDEX_BUFFER_BIT | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT |
                 VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT |
                 VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT |
                 (V.bda ? VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT : 0),
    };
    VkBuffer b = VK_NULL_HANDLE;
    VkResult r = vk.vkCreateBuffer(V.dev, &bi, NULL, &b);
    if (r != VK_SUCCESS) {
        VRED("shadow pool %#lx+%#llx: vkCreateBuffer %d", (unsigned long)lo, (unsigned long long)n, r);
        return 0;
    }
    VkMemoryRequirements mr = {0};
    vk.vkGetBufferMemoryRequirements(V.dev, b, &mr);
    uint32_t mtype = pick_shadow_mem_type(mr.memoryTypeBits, shadow_cached_wanted());
    if (mtype == UINT32_MAX) {
        VRED("shadow pool %#lx+%#llx: no host-visible memory type (%#x)", (unsigned long)lo, (unsigned long long)n, mr.memoryTypeBits);
        vk.vkDestroyBuffer(V.dev, b, NULL);
        return 0;
    }
    VkMemoryAllocateFlagsInfo af = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO,
        .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT,
    };
    VkMemoryAllocateInfo ai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .pNext = V.bda ? &af : NULL,
        .allocationSize = mr.size,
        .memoryTypeIndex = mtype,
    };
    VkDeviceMemory m = VK_NULL_HANDLE;
    if ((r = vk.vkAllocateMemory(V.dev, &ai, NULL, &m)) != VK_SUCCESS) {
        VRED("shadow pool %#lx+%#llx: vkAllocateMemory %d (%llu bytes)", (unsigned long)lo, (unsigned long long)n, r, (unsigned long long)mr.size);
        vk.vkDestroyBuffer(V.dev, b, NULL);
        return 0;
    }
    if ((r = vk.vkBindBufferMemory(V.dev, b, m, 0)) != VK_SUCCESS) {
        VRED("shadow pool %#lx+%#llx: vkBindBufferMemory %d", (unsigned long)lo, (unsigned long long)n, r);
        vk.vkFreeMemory(V.dev, m, NULL);
        vk.vkDestroyBuffer(V.dev, b, NULL);
        return 0;
    }
    void *mapped = NULL;
    if ((r = vk.vkMapMemory(V.dev, m, 0, VK_WHOLE_SIZE, 0, &mapped)) != VK_SUCCESS || !mapped) {
        VRED("shadow pool %#lx+%#llx: vkMapMemory %d", (unsigned long)lo, (unsigned long long)n, r);
        vk.vkFreeMemory(V.dev, m, NULL);
        vk.vkDestroyBuffer(V.dev, b, NULL);
        return 0;
    }

    uint32_t npages = (uint32_t)((n + 4095u) >> 12);
    uint32_t nchunks = (npages + SH_CHUNK_PAGES - 1u) >> SH_CHUNK_SHIFT;
    if (!nchunks) nchunks = 1u;
    sh_chunk_t *chunks = calloc(nchunks, sizeof *chunks);
    uint64_t *gpu_fence = calloc(npages ? npages : 1u, sizeof(uint64_t));
    if (!chunks || !gpu_fence) {
        free(chunks);
        free(gpu_fence);
        vk.vkUnmapMemory(V.dev, m);
        vk.vkFreeMemory(V.dev, m, NULL);
        vk.vkDestroyBuffer(V.dev, b, NULL);
        return 0;
    }

    VkMemoryPropertyFlags mflags = mtype < VK_MAX_MEMORY_TYPES ? V.memp.memoryTypes[mtype].propertyFlags : 0;
    uint8_t noncoh = !(mflags & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    static _Atomic uint32_t logged_type = UINT32_MAX;
    if (atomic_exchange(&logged_type, mtype) != mtype) {
        VLOG("shadow pool memory: type %u (%#x), %s", mtype, (unsigned)mflags, noncoh ? "cached, flushed and invalidated" : "coherent");
    }

    copy_guest_to_shadow((uint8_t *)mapped, lo, (size_t)n);
    if (noncoh) {
        VkMappedMemoryRange whole = {.sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE, .memory = m, .offset = 0, .size = VK_WHOLE_SIZE};
        if ((r = vk.vkFlushMappedMemoryRanges(V.dev, 1, &whole)) != VK_SUCCESS) {
            VRED("shadow pool %#lx+%#llx: vkFlushMappedMemoryRanges %d", (unsigned long)lo, (unsigned long long)n, r);
            free(chunks);
            free(gpu_fence);
            vk.vkUnmapMemory(V.dev, m);
            vk.vkFreeMemory(V.dev, m, NULL);
            vk.vkDestroyBuffer(V.dev, b, NULL);
            return 0;
        }
    }
    const void *dirty_span = nvn_dirty_span((const void *)lo, (size_t)n);

    VkDeviceAddress dev_addr = 0;
    if (V.bda) {
        VkBufferDeviceAddressInfo bdi = {
            .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO,
            .buffer = b,
        };
        dev_addr = vk.vkGetBufferDeviceAddress(V.dev, &bdi);
    }

    pthread_mutex_lock(&g_shmu);
    if (g_nslabs == g_slabcap) {
        int ncap = g_slabcap ? g_slabcap * 2 : 32;
        sh_slab_t *ns = realloc(g_slabs, (size_t)ncap * sizeof *ns);
        if (!ns) {
            pthread_mutex_unlock(&g_shmu);
            free(chunks);
            free(gpu_fence);
            vk.vkUnmapMemory(V.dev, m);
            vk.vkFreeMemory(V.dev, m, NULL);
            vk.vkDestroyBuffer(V.dev, b, NULL);
            return 0;
        }
        g_slabs = ns;
        g_slabcap = ncap;
    }
    int ins = 0;
    while (ins < g_nslabs && g_slabs[ins].lo < lo) ins++;
    if (ins < g_nslabs) {
        memmove(&g_slabs[ins + 1], &g_slabs[ins], (size_t)(g_nslabs - ins) * sizeof *g_slabs);
    }
    g_slabs[ins] = (sh_slab_t){
        .lo = lo,
        .hi = hi,
        .shadow = (uint8_t *)mapped,
        .mem = m,
        .alloc_size = mr.size,
        .noncoh = noncoh,
        .npages = npages,
        .nchunks = nchunks,
        .chunks = chunks,
        .gpu_fence = gpu_fence,
        .dirty_span = dirty_span,
        .last_clean_clock = 0,
        .span_check_epoch = 0,
        .n_hot = 0,
        .has_active = 0,
        .sync_all = 0,
        .all_prot = 0,
        .has_new_active = 0,
    };
    g_nslabs++;
    pthread_mutex_unlock(&g_shmu);

    *buf = b;
    *mem = m;
    if (bda) *bda = dev_addr;
    *mapped_out = (uint8_t *)mapped;
    return 1;
}

void vka_shadow_free_seg(uintptr_t lo, uintptr_t hi, VkBuffer buf, VkDeviceMemory mem, uint8_t *mapped, int waited) {
    (void)mapped;
    pthread_mutex_lock(&g_shmu);
    for (int i = 0; i < g_nslabs; i++) {
        if (g_slabs[i].lo == lo && g_slabs[i].hi == hi) {
            free(g_slabs[i].chunks);
            free(g_slabs[i].gpu_fence);
            memmove(&g_slabs[i], &g_slabs[i + 1], (size_t)(g_nslabs - i - 1) * sizeof *g_slabs);
            g_nslabs--;
            break;
        }
    }
    pthread_mutex_unlock(&g_shmu);

    if (waited) {
        if (mem) vk.vkUnmapMemory(V.dev, mem);
        if (buf) vk.vkDestroyBuffer(V.dev, buf, NULL);
        if (mem) vk.vkFreeMemory(V.dev, mem, NULL);
    }
}

void vka_shadow_note_read(uint64_t addr, uint64_t len) {
    if (!vka_shadow_on() || !len) return;
    int unbounded = len > (16ull << 20);
    uint64_t end = unbounded ? UINT64_MAX : (addr + len < addr ? UINT64_MAX : addr + len);

    pthread_mutex_lock(&g_shmu);
    for (int i = 0; i < g_nslabs; i++) {
        sh_slab_t *s = &g_slabs[i];
        if (s->hi <= addr) continue;
        if (!unbounded && s->lo >= end) break;
        s->has_active = 1;
        if (unbounded) {
            if (!s->sync_all) {
                s->sync_all = 1;
                s->has_new_active = 1;
                s->all_prot = 0;
            }
            continue;
        }
        if (s->sync_all) continue;
        uintptr_t a = addr > s->lo ? (uintptr_t)addr : s->lo;
        uintptr_t e = end < s->hi ? (uintptr_t)end : s->hi;
        if (e <= a) continue;
        uint32_t p0 = (uint32_t)((a - s->lo) >> 12);
        uint32_t p1 = (uint32_t)((e - 1 - s->lo) >> 12);
        if (p1 >= s->npages) p1 = s->npages - 1;
        uint32_t c0 = p0 >> SH_CHUNK_SHIFT;
        uint32_t c1 = p1 >> SH_CHUNK_SHIFT;
        for (uint32_t ci = c0; ci <= c1; ci++) {
            uint32_t b0 = (ci == c0) ? (p0 & 63u) : 0u;
            uint32_t b1 = (ci == c1) ? (p1 & 63u) : 63u;
            uint64_t add = (b1 - b0 >= 63u) ? UINT64_MAX : (((1ull << (b1 - b0 + 1u)) - 1ull) << b0);
            sh_chunk_t *c = &s->chunks[ci];
            uint64_t prev = c->active_mask;
            if (add & ~prev) {
                c->active_mask = prev | add;
                c->has_new_active = 1;
                s->has_new_active = 1;
                if (!c->prot_ok) s->all_prot = 0;
            }
        }
    }
    pthread_mutex_unlock(&g_shmu);
}

void vka_shadow_note_read_all(void) {
    if (!vka_shadow_on()) return;
    pthread_mutex_lock(&g_shmu);
    for (int i = 0; i < g_nslabs; i++) {
        sh_slab_t *s = &g_slabs[i];
        s->has_active = 1;
        if (!s->sync_all) {
            s->sync_all = 1;
            s->has_new_active = 1;
            s->all_prot = 0;
        }
    }
    pthread_mutex_unlock(&g_shmu);
}

void vka_shadow_note_write(uint64_t addr, uint64_t len) {   // (called whether the pool is on or not)
    if (g_diag & PN_VKB_DIAG_OVERLAP) pn_vkb_overlap_write(addr, len);
    if (!vka_shadow_on() || !len) return;
    uint64_t end = addr + len < addr ? UINT64_MAX : addr + len;

    pthread_mutex_lock(&g_shmu);
    if (g_nrec > 0) {
        sh_write_t *prev = &g_rec[g_nrec - 1];
        uint64_t pend = prev->addr + prev->len;
        if (addr <= pend && end >= prev->addr) {
            uint64_t nlo = addr < prev->addr ? addr : prev->addr;
            uint64_t nhi = end > pend ? end : pend;
            prev->addr = nlo;
            prev->len = nhi - nlo;
            pthread_mutex_unlock(&g_shmu);
            return;
        }
    }
    if (g_nrec == g_reccap) {
        int ncap = g_reccap ? g_reccap * 2 : 64;
        sh_write_t *nr = realloc(g_rec, (size_t)ncap * sizeof *nr);
        if (!nr) {
            pthread_mutex_unlock(&g_shmu);
            return;
        }
        g_rec = nr;
        g_reccap = ncap;
    }
    g_rec[g_nrec++] = (sh_write_t){addr, end - addr};
    pthread_mutex_unlock(&g_shmu);
}

static inline uint64_t chunk_valid_mask(const sh_slab_t *s, uint32_t ci) {
    uint32_t base_p = ci << SH_CHUNK_SHIFT;
    if (base_p >= s->npages) return 0ull;
    uint32_t rem = s->npages - base_p;
    if (rem >= SH_CHUNK_PAGES) return UINT64_MAX;
    return (1ull << rem) - 1ull;
}

static inline uint64_t bounds_to_chunk_mask(size_t d_lo, size_t d_hi, uint64_t valid) {
    if (d_hi <= d_lo) return 0ull;
    uint32_t b0 = (uint32_t)(d_lo >> 12);
    uint32_t b1 = (uint32_t)((d_hi - 1u) >> 12);
    if (b0 >= SH_CHUNK_PAGES) return 0ull;
    if (b1 >= SH_CHUNK_PAGES) b1 = SH_CHUNK_PAGES - 1u;
    uint64_t m = (b1 - b0 >= 63u) ? UINT64_MAX : (((1ull << (b1 - b0 + 1u)) - 1ull) << b0);
    return m & valid;
}

/* Write-only memcpy of active/dirty pages in a chunk (never reads back from uncached shadow). */
static void sync_chunk_pages(sh_slab_t *s, uint32_t ci, uint64_t mask, uint64_t done, uint64_t *copied_pages_out) {
    sh_chunk_t *c = &s->chunks[ci];
    uint32_t base_p = ci << SH_CHUNK_SHIFT;
    if (c->max_gpu_fence > done) {
        uint64_t m = mask;
        while (m) {
            uint32_t b = (uint32_t)__builtin_ctzll(m);
            m &= m - 1ull;
            if (s->gpu_fence[base_p + b] > done) mask &= ~(1ull << b);
        }
    }
    if (!mask) return;

    uint64_t m = mask;
    uint64_t ncopied = 0;
    while (m) {
        uint32_t b0 = (uint32_t)__builtin_ctzll(m);
        uint64_t shifted = m >> b0;
        uint32_t run = (shifted == UINT64_MAX) ? (SH_CHUNK_PAGES - b0) : (uint32_t)__builtin_ctzll(~shifted);
        if (b0 + run > SH_CHUNK_PAGES) run = SH_CHUNK_PAGES - b0;
        uint64_t clear = (run >= SH_CHUNK_PAGES) ? UINT64_MAX : (((1ull << run) - 1ull) << b0);
        m &= ~clear;

        size_t off = (size_t)(base_p + b0) << 12;
        uintptr_t pg_addr = s->lo + off;
        size_t len = (size_t)run << 12;
        if (pg_addr + len > s->hi) len = s->hi - pg_addr;
        copy_guest_to_shadow(s->shadow + off, pg_addr, len);
        if (s->noncoh) queue_flush_locked(s, off, len);
        ncopied += run;
    }
    c->synced_mask |= mask;
    *copied_pages_out += ncopied;
}

static int protect_chunk_stamp(const void *chunk_addr, size_t chunk_len, uint64_t *stamp_out) {
    if (!nvn_dirty_span(chunk_addr, chunk_len)) return 0;
    uint64_t f0 = 0, f1 = 0;
    int err0 = 0, err1 = 0;
    uint64_t new_stamp = nvn_dirty_now();
    nvn_dirty_mp_fail(&f0, &err0);
    nvn_dirty_protect(chunk_addr, chunk_len);
    nvn_dirty_mp_fail(&f1, &err1);
    if (f1 != f0) return 0;
    *stamp_out = new_stamp;
    return 1;
}

void vka_shadow_sync_pre(void) {
    if (!vka_shadow_on()) return;
    uint64_t done = vka_done();

    pthread_mutex_lock(&g_shmu);
    uint64_t t0 = now_ns();
    g_stat_sync_calls++;
    uint64_t epoch = g_sub_epoch;

    for (int i = 0; i < g_nslabs; i++) {
        sh_slab_t *s = &g_slabs[i];
        if (!s->has_active) continue;

        /* Lazily bind dirty_span or clear it if the underlying range was retired. */
        if (s->span_check_epoch != epoch) {
            s->span_check_epoch = epoch;
            const void *cur_span = nvn_dirty_span((const void *)s->lo, (size_t)(s->hi - s->lo));
            if (cur_span != s->dirty_span) {
                s->dirty_span = cur_span;
                s->last_clean_clock = 0;
                if (!cur_span) s->all_prot = 0;
            }
        }

        /* Global clock fast-path: skip entire slab in O(1) when clean and all active chunks protected. */
        if (s->dirty_span != NULL &&
            s->n_hot == 0 &&
            s->all_prot &&
            !s->has_new_active &&
            s->last_clean_clock != 0 &&
            nvn_dirty_now() == s->last_clean_clock) {
            g_stat_fast_skips++;
            continue;
        }

        int all = s->sync_all;
        if (s->dirty_span == NULL) {
            int any_new_pending = 0;
            for (uint32_t ci = 0; ci < s->nchunks; ci++) {
                sh_chunk_t *c = &s->chunks[ci];
                uint64_t valid = chunk_valid_mask(s, ci);
                uint64_t act = all ? valid : c->active_mask;
                if (!act) continue;

                int new_sub = (c->sync_epoch != epoch);
                uint64_t new_pages = (c->has_new_active || (all && !c->synced_all)) ? (act & ~c->synced_mask) : 0ull;
                uint64_t to_copy = new_sub ? act : new_pages;
                if (to_copy) {
                    sync_chunk_pages(s, ci, to_copy, done, &g_stat_pages_copied);
                    c->sync_epoch = epoch;
                }
                if ((act & ~c->synced_mask) == 0ull) {
                    c->has_new_active = 0;
                    if (all) c->synced_all = 1;
                } else {
                    any_new_pending = 1;
                }
            }
            s->has_new_active = (uint8_t)any_new_pending;
            continue;
        }

        uint64_t scan_clk = nvn_dirty_now();
        int all_prot = 1;
        int any_new_pending = 0;
        int any_mp_fail = 0;

        for (uint32_t ci = 0; ci < s->nchunks; ci++) {
            sh_chunk_t *c = &s->chunks[ci];
            uint64_t valid = chunk_valid_mask(s, ci);
            uint64_t act = all ? valid : c->active_mask;
            if (!act) continue;

            uintptr_t chunk_addr = s->lo + ((uintptr_t)ci << (12 + SH_CHUNK_SHIFT));
            size_t chunk_len = s->hi - chunk_addr;
            if (chunk_len > SH_CHUNK_BYTES) chunk_len = SH_CHUNK_BYTES;

            int new_sub = (c->sync_epoch != epoch);
            uint64_t new_pages = (c->has_new_active || (all && !c->synced_all)) ? (act & ~c->synced_mask) : 0ull;

            if (c->hot) {
                uint64_t to_copy = new_sub ? act : new_pages;
                if (new_sub && (uint32_t)c->clean_streak + 1u >= SH_COOL_THRESH) {
                    /* Cool back to COLD: stamp and protect before copying active pages. */
                    uint64_t new_stamp = 0;
                    if (protect_chunk_stamp((const void *)chunk_addr, chunk_len, &new_stamp)) {
                        c->prot_ok = 1;
                        c->stamp = new_stamp;
                    } else {
                        c->prot_ok = 0;
                        any_mp_fail = 1;
                    }
                    if (to_copy) sync_chunk_pages(s, ci, to_copy, done, &g_stat_pages_copied);
                    c->hot = 0;
                    if (s->n_hot > 0) s->n_hot--;
                    c->hot_streak = 0;
                    c->clean_streak = 0;
                    c->sync_epoch = epoch;
                } else {
                    if (to_copy) sync_chunk_pages(s, ci, to_copy, done, &g_stat_pages_copied);
                    if (new_sub) {
                        c->clean_streak++;
                        c->sync_epoch = epoch;
                    }
                }
                if ((act & ~c->synced_mask) == 0ull) {
                    c->has_new_active = 0;
                    if (all) c->synced_all = 1;
                } else {
                    any_new_pending = 1;
                }
                if (c->hot || !c->prot_ok) all_prot = 0;
                continue;
            }

            /* COLD chunk: initial protection or retry after mprotect failure. */
            if (!c->prot_ok) {
                uint64_t new_stamp = 0;
                if (protect_chunk_stamp((const void *)chunk_addr, chunk_len, &new_stamp)) {
                    c->prot_ok = 1;
                    c->stamp = new_stamp;
                } else {
                    c->prot_ok = 0;
                    all_prot = 0;
                    any_mp_fail = 1;
                }
                sync_chunk_pages(s, ci, act, done, &g_stat_pages_copied);
                c->sync_epoch = epoch;
                c->hot_streak = 0;
                if ((act & ~c->synced_mask) == 0ull) {
                    c->has_new_active = 0;
                    if (all) c->synced_all = 1;
                } else {
                    any_new_pending = 1;
                }
                continue;
            }

            /* COLD and prot_ok: skip if no page in chunk was written since c->stamp. */
            if (!nvn_dirty_since_span(s->dirty_span, (const void *)chunk_addr, chunk_len, c->stamp)) {
                if (new_sub) {
                    c->hot_streak = 0;
                    c->sync_epoch = epoch;
                }
                if (new_pages) {
                    sync_chunk_pages(s, ci, new_pages, done, &g_stat_pages_copied);
                }
                if ((act & ~c->synced_mask) == 0ull) {
                    c->has_new_active = 0;
                    if (all) c->synced_all = 1;
                } else {
                    any_new_pending = 1;
                }
                continue;
            }

            /* Dirty COLD chunk. */
            if (new_sub) c->hot_streak++;
            uint64_t old_stamp = c->stamp;
            if (c->hot_streak >= SH_HOT_THRESH) {
                /* Transition to HOT: stop calling nvn_dirty_protect to avoid SIGSEGV storms. */
                size_t d_lo = 0, d_hi = chunk_len;
                if (!nvn_dirty_bounds_since(s->dirty_span, (const void *)chunk_addr, chunk_len, old_stamp, &d_lo, &d_hi)) {
                    d_lo = 0;
                    d_hi = 0;
                }
                uint64_t to_copy = (act & bounds_to_chunk_mask(d_lo, d_hi, valid)) | new_pages;
                sync_chunk_pages(s, ci, to_copy, done, &g_stat_pages_copied);
                c->hot = 1;
                s->n_hot++;
                c->prot_ok = 0;
                c->clean_streak = 0;
                c->sync_epoch = epoch;
                all_prot = 0;
            } else {
                uint64_t new_stamp = 0;
                int prot_ok = protect_chunk_stamp((const void *)chunk_addr, chunk_len, &new_stamp);
                size_t d_lo = 0, d_hi = chunk_len;
                if (!nvn_dirty_bounds_since(s->dirty_span, (const void *)chunk_addr, chunk_len, old_stamp, &d_lo, &d_hi)) {
                    d_lo = 0;
                    d_hi = 0;
                }
                uint64_t to_copy = (act & bounds_to_chunk_mask(d_lo, d_hi, valid)) | new_pages;
                sync_chunk_pages(s, ci, to_copy, done, &g_stat_pages_copied);
                c->sync_epoch = epoch;
                if (prot_ok) {
                    c->prot_ok = 1;
                    c->stamp = new_stamp;
                } else {
                    c->prot_ok = 0;
                    all_prot = 0;
                    any_mp_fail = 1;
                }
            }
            if ((act & ~c->synced_mask) == 0ull) {
                c->has_new_active = 0;
                if (all) c->synced_all = 1;
            } else {
                any_new_pending = 1;
            }
        }

        s->all_prot = (uint8_t)all_prot;
        s->has_new_active = (uint8_t)any_new_pending;
        s->last_clean_clock = (s->n_hot == 0 && all_prot && !any_new_pending && !any_mp_fail) ? scan_clk : 0ull;
    }
    flush_queued_locked();
    g_stat_sync_ns += now_ns() - t0;
    pthread_mutex_unlock(&g_shmu);
}

static void mark_writes_fence_locked(uint64_t fence) {
    for (int w = 0; w < g_nrec; w++) {
        uint64_t addr = g_rec[w].addr;
        uint64_t end = addr + g_rec[w].len;
        for (int i = 0; i < g_nslabs; i++) {
            sh_slab_t *s = &g_slabs[i];
            if (s->hi <= addr) continue;
            if (s->lo >= end) break;
            uintptr_t a = addr > s->lo ? (uintptr_t)addr : s->lo;
            uintptr_t e = end < s->hi ? (uintptr_t)end : s->hi;
            if (e <= a) continue;
            uint32_t p0 = (uint32_t)((a - s->lo) >> 12);
            uint32_t p1 = (uint32_t)((e - 1 - s->lo) >> 12);
            if (p1 >= s->npages) p1 = s->npages - 1;
            for (uint32_t p = p0; p <= p1; p++) {
                if (s->gpu_fence[p] < fence) s->gpu_fence[p] = fence;
            }
            uint32_t c0 = p0 >> SH_CHUNK_SHIFT;
            uint32_t c1 = p1 >> SH_CHUNK_SHIFT;
            for (uint32_t ci = c0; ci <= c1; ci++) {
                if (s->chunks[ci].max_gpu_fence < fence) s->chunks[ci].max_gpu_fence = fence;
            }
        }
    }
}

void vka_shadow_mark_pending(uint64_t pending_fence) {
    if (!vka_shadow_on() || !pending_fence) return;
    pthread_mutex_lock(&g_shmu);
    mark_writes_fence_locked(pending_fence);
    pthread_mutex_unlock(&g_shmu);
}

int vka_shadow_commit(uint64_t fence) {
    if (!vka_shadow_on()) return 0;
    pthread_mutex_lock(&g_shmu);
    if (!g_nrec) {
        pthread_mutex_unlock(&g_shmu);
        return 0;
    }
    mark_writes_fence_locked(fence);
    if (g_nfly + g_nrec > g_flycap) {
        int ncap = g_flycap ? g_flycap * 2 : 128;
        while (ncap < g_nfly + g_nrec) ncap *= 2;
        sh_inflight_t *nf = realloc(g_fly, (size_t)ncap * sizeof *nf);
        if (!nf) {
            g_nrec = 0;
            pthread_mutex_unlock(&g_shmu);
            return 0;
        }
        g_fly = nf;
        g_flycap = ncap;
    }
    for (int i = 0; i < g_nrec; i++) {
        g_fly[g_nfly++] = (sh_inflight_t){fence, g_rec[i].addr, g_rec[i].len};
    }
    g_nrec = 0;
    pthread_mutex_unlock(&g_shmu);
    return 1;
}

void vka_shadow_discard(void) {
    if (!vka_shadow_on()) return;
    pthread_mutex_lock(&g_shmu);
    g_nrec = 0;
    pthread_mutex_unlock(&g_shmu);
}

void vka_shadow_sync_post(uint64_t fence) {
    if (!vka_shadow_on()) return;
    pthread_mutex_lock(&g_shmu);
    int w = 0;
    for (int i = 0; i < g_nfly; i++) {
        sh_inflight_t e = g_fly[i];
        if (e.fence > fence) {
            g_fly[w++] = e;
            continue;
        }
        uint64_t addr = e.addr;
        uint64_t end = addr + e.len;
        for (int s_idx = 0; s_idx < g_nslabs; s_idx++) {
            sh_slab_t *s = &g_slabs[s_idx];
            if (s->hi <= addr) continue;
            if (s->lo >= end) break;
            uintptr_t a = addr > s->lo ? (uintptr_t)addr : s->lo;
            uintptr_t hi_ov = end < s->hi ? (uintptr_t)end : s->hi;
            if (hi_ov > a) {
                if (s->noncoh) {
                    VkMappedMemoryRange ir = sh_range(s, (size_t)(a - s->lo), (size_t)(hi_ov - a));
                    VkResult r = vk.vkInvalidateMappedMemoryRanges(V.dev, 1, &ir);
                    if (r != VK_SUCCESS) VRED("shadow pool: vkInvalidateMappedMemoryRanges %d", r);
                }
                dm_guest_write_prepare((void *)a, (size_t)(hi_ov - a));
                copy_shadow_to_guest(a, s->shadow + (a - s->lo), (size_t)(hi_ov - a));
            }
        }
    }
    g_nfly = w;
    pthread_mutex_unlock(&g_shmu);
}

void vka_shadow_stats(uint64_t *slabs, uint64_t *sync_calls, uint64_t *fast_skips, uint64_t *pages_copied, uint64_t *hot_chunks) {
    pthread_mutex_lock(&g_shmu);
    if (slabs) *slabs = (uint64_t)g_nslabs;
    if (sync_calls) *sync_calls = g_stat_sync_calls;
    if (fast_skips) *fast_skips = g_stat_fast_skips;
    if (pages_copied) *pages_copied = g_stat_pages_copied;
    if (hot_chunks) {
        uint64_t h = 0;
        for (int i = 0; i < g_nslabs; i++) h += g_slabs[i].n_hot;
        *hot_chunks = h;
    }
    pthread_mutex_unlock(&g_shmu);
}

/* What the shadow copies cost so far: bytes copied into the shadow slabs (whole 4 KiB pages) and the time spent in vka_shadow_sync_pre. */
void vka_shadow_cost(uint64_t *bytes, uint64_t *ns) {
    pthread_mutex_lock(&g_shmu);
    *bytes = g_stat_pages_copied << 12;
    *ns = g_stat_sync_ns;
    pthread_mutex_unlock(&g_shmu);
}

void vka_shadow_cap_prepare(void) {
    if (!vka_shadow_on()) return;
    vka_shadow_sync_pre();
    pthread_mutex_lock(&g_shmu);
    for (int i = 0; i < g_nslabs; i++) {
        if (!g_slabs[i].noncoh) continue;
        VkMappedMemoryRange r = {
            .sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
            .memory = g_slabs[i].mem,
            .offset = 0,
            .size = VK_WHOLE_SIZE,
        };
        VkResult res = vk.vkInvalidateMappedMemoryRanges(V.dev, 1, &r);
        if (res != VK_SUCCESS) VRED("shadow pool: vkInvalidateMappedMemoryRanges %d", res);
    }
    pthread_mutex_unlock(&g_shmu);
}

// Precondition: caller holds the guest world stopped (or GPU idle after vka_shadow_cap_prepare)
// and queries a range that does not cross a 4096-byte guest page boundary.
const uint8_t *vka_shadow_cap_page(uintptr_t addr, size_t len) {
    if (!vka_shadow_on() || !len) return NULL;
    pthread_mutex_lock(&g_shmu);
    int lo = 0, hi = g_nslabs - 1;
    const uint8_t *ret = NULL;
    while (lo <= hi) {
        int m = (lo + hi) / 2;
        sh_slab_t *s = &g_slabs[m];
        if (addr < s->lo) hi = m - 1;
        else if (addr >= s->hi) lo = m + 1;
        else {
            if (len <= s->hi - addr) {
                uint32_t p0 = (uint32_t)((addr - s->lo) >> 12);
                uint32_t p1 = (uint32_t)(((addr - s->lo) + (len - 1)) >> 12);
                uint32_t ci = p0 >> SH_CHUNK_SHIFT;
                if (p0 == p1 && ci < s->nchunks && ((s->chunks[ci].synced_mask >> (p0 & 63u)) & 1ull))
                    ret = s->shadow + (addr - s->lo);
            }
            break;
        }
    }
    pthread_mutex_unlock(&g_shmu);
    return ret;
}

// Caller must have already drained g_nfly/g_nrec via gpb_finish().
void vka_shadow_replay_reset(void) {
    if (!vka_shadow_on()) return;
    pthread_mutex_lock(&g_shmu);
    for (int i = 0; i < g_nslabs; i++) {
        sh_slab_t *s = &g_slabs[i];
        s->all_prot = 0;
        s->last_clean_clock = 0;
        s->has_new_active = s->has_active;
        memset(s->gpu_fence, 0, (size_t)(s->npages ? s->npages : 1u) * sizeof(uint64_t));
        for (uint32_t ci = 0; ci < s->nchunks; ci++) {
            sh_chunk_t *c = &s->chunks[ci];
            c->synced_mask = 0;
            c->synced_all = 0;
            c->prot_ok = 0;
            c->has_new_active = (c->active_mask != 0);
            c->max_gpu_fence = 0;
        }
    }
    pthread_mutex_unlock(&g_shmu);
}
#endif
