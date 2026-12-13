// ShadowBufferPool: coherent host-visible VkBuffer backing for GPUs without VK_EXT_map_memory_placed or fd_alias.
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_hal.h"
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

uint64_t dm_guest_unmapped(uintptr_t addr, uint64_t len);
uint64_t dm_guest_read_mapped(void *dst, uintptr_t a, size_t n);

typedef struct {
    uintptr_t lo, hi;
    uint8_t *shadow;
    uint32_t npages;
    uint8_t *active;
    uint64_t *gpu_fence;
    int has_active;
    int sync_all;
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

static uint32_t pick_shadow_mem_type(uint32_t type_bits) {
    VkMemoryPropertyFlags hv = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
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
    uint32_t mtype = pick_shadow_mem_type(mr.memoryTypeBits);
    if (mtype == UINT32_MAX) {
        VRED("shadow pool %#lx+%#llx: no coherent host-visible memory type (%#x)", (unsigned long)lo, (unsigned long long)n, mr.memoryTypeBits);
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
    uint8_t *active = calloc(npages ? npages : 1u, 1);
    uint64_t *gpu_fence = calloc(npages ? npages : 1u, sizeof(uint64_t));
    if (!active || !gpu_fence) {
        free(active);
        free(gpu_fence);
        vk.vkUnmapMemory(V.dev, m);
        vk.vkFreeMemory(V.dev, m, NULL);
        vk.vkDestroyBuffer(V.dev, b, NULL);
        return 0;
    }

    copy_guest_to_shadow((uint8_t *)mapped, lo, (size_t)n);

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
            free(active);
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
        .npages = npages,
        .active = active,
        .gpu_fence = gpu_fence,
        .has_active = 0,
        .sync_all = 0,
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
            free(g_slabs[i].active);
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
            s->sync_all = 1;
            continue;
        }
        if (s->sync_all) continue;
        uintptr_t a = addr > s->lo ? (uintptr_t)addr : s->lo;
        uintptr_t e = end < s->hi ? (uintptr_t)end : s->hi;
        if (e <= a) continue;
        uint32_t p0 = (uint32_t)((a - s->lo) >> 12);
        uint32_t p1 = (uint32_t)((e - 1 - s->lo) >> 12);
        if (p1 >= s->npages) p1 = s->npages - 1;
        for (uint32_t p = p0; p <= p1; p++) s->active[p] = 1;
    }
    pthread_mutex_unlock(&g_shmu);
}

void vka_shadow_note_read_all(void) {
    if (!vka_shadow_on()) return;
    pthread_mutex_lock(&g_shmu);
    for (int i = 0; i < g_nslabs; i++) {
        g_slabs[i].has_active = 1;
        g_slabs[i].sync_all = 1;
    }
    pthread_mutex_unlock(&g_shmu);
}

void vka_shadow_note_write(uint64_t addr, uint64_t len) {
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

void vka_shadow_sync_pre(void) {
    if (!vka_shadow_on()) return;
    uint64_t done = vka_done();
    uint8_t tmp[4096];

    pthread_mutex_lock(&g_shmu);
    for (int i = 0; i < g_nslabs; i++) {
        sh_slab_t *s = &g_slabs[i];
        if (!s->has_active) continue;
        int all = s->sync_all;
        for (uint32_t p = 0; p < s->npages; p++) {
            if (!all && !s->active[p]) continue;
            if (s->gpu_fence[p] > done) continue;
            size_t off = (size_t)p << 12;
            uintptr_t pg_addr = s->lo + off;
            size_t pg_len = s->hi - pg_addr;
            if (pg_len > 4096u) pg_len = 4096u;
            if (!dm_guest_unmapped(pg_addr, (uint64_t)pg_len)) {
                if (memcmp(s->shadow + off, (const void *)pg_addr, pg_len) != 0) {
                    memcpy(s->shadow + off, (const void *)pg_addr, pg_len);
                }
            } else {
                dm_guest_read_mapped(tmp, pg_addr, pg_len);
                if (memcmp(s->shadow + off, tmp, pg_len) != 0) {
                    memcpy(s->shadow + off, tmp, pg_len);
                }
            }
        }
    }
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
                copy_shadow_to_guest(a, s->shadow + (a - s->lo), (size_t)(hi_ov - a));
            }
        }
    }
    g_nfly = w;
    pthread_mutex_unlock(&g_shmu);
}
#endif
