// SPDX-License-Identifier: GPL-3.0-only
// The shadow buffer pool before (old_shadow.h, with OLD) and after (src/memory/shadow): tests/test_shadow_old_c.py builds this file once with each, runs
// both and compares every line: what Vulkan and the host are asked, and after each step the slabs, the guest's memory and the counts. The guest's memory is tracked by
// rt-memory's own tracker, with real pages and faults; a made-up GPU writes its results into the slabs. Each configuration has a process and a log of its own.
// Usage: <program> <the configurations>, in an empty folder.
#include <android/hardware_buffer.h>
#ifdef OLD
#include "old_shadow.h"
#else
#include "vka.h"
#include "vka_hal.h"
#include "vka_fd_alias.h"
#include "../nvn/nvn_dirty.h"
PnVkbShadowHost vka_shadow_host(void) {   // vka_mem.c
    return (PnVkbShadowHost){
        .device = vka_seg_device(&vk, V.pd, V.dev, &V.memp, V.guest_type, V.bda, 0),
        .flush = (PnVkbFn)vk.vkFlushMappedMemoryRanges, .invalidate = (PnVkbFn)vk.vkInvalidateMappedMemoryRanges, .atom = V.props.limits.nonCoherentAtomSize,
        .guest_unmapped = dm_guest_unmapped, .guest_read = dm_guest_read_mapped, .guest_write = dm_guest_write_prepare,
    };
}
#endif
int AHardwareBuffer_allocate(const AHardwareBuffer_Desc *d, AHardwareBuffer **o) { (void)d; (void)o; return -1; }
void AHardwareBuffer_release(AHardwareBuffer *b) { (void)b; }
int AHardwareBuffer_sendHandleToUnixSocket(const AHardwareBuffer *b, int s) { (void)b; (void)s; return -1; }
#include <signal.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
static uint64_t rs;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) (rnd() % (uint64_t)(n))
#define SAY(...) fprintf(stderr, __VA_ARGS__)

// ---------- The game's memory ----------
#define AT ((uint8_t *)0xA00000000)
enum { HOST_PAGE = 16384, ALL = 10 << 20, SEG = 5 << 18, NSEG = ALL / SEG };   // a page of any phone or Mac; a segment ends inside a chunk
static uint8_t g_away[ALL / HOST_PAGE];   // pages the guest has not mapped
static uint64_t g_done, g_fence;
static int g_cfg, g_strategy = VKA_MEM_SHADOW;
static struct PnLiveControls g_live;
uint64_t g_t0_ns;
vka_fns vk;
vka_dev V;
uint32_t g_diag;
uint64_t now_ns(void) { return 0; }
uint64_t vka_done(void) { return g_done; }
int vka_hung(void) { return 0; }
struct PnLiveControls *vka_rt_live(void) { return g_cfg % 5 ? &g_live : NULL; }
vka_mem_strategy_t __wrap_vka_hal_mem_strategy(void) { return (vka_mem_strategy_t)g_strategy; }
int __wrap_vka_hal_shadow_cached(void) { return g_cfg >> 1 & 1; }
int __wrap_vka_hal_dirty_chunk(void) { return g_cfg >> 2 & 1; }
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) {
    for (uint32_t i = 0; i < V.memp.memoryTypeCount; i++)
        if ((bits >> i & 1) && (V.memp.memoryTypes[i].propertyFlags & want) == want && !(V.memp.memoryTypes[i].propertyFlags & avoid)) return i;
    return UINT32_MAX;
}
static int away(uintptr_t a) { return a - (uintptr_t)AT < ALL && g_away[(a - (uintptr_t)AT) / HOST_PAGE]; }
uint64_t dm_guest_unmapped(uintptr_t a, size_t n) {
    uint64_t c = 0;
    for (uintptr_t p = a & ~(uintptr_t)4095; p < a + n; p += 4096) c += away(p) != 0;
    return c;
}
uint64_t dm_guest_read_mapped(void *dst, uintptr_t a, size_t n) {
    for (size_t i = 0, k; i < n; i += k) {
        k = 4096 - ((a + i) & 4095);
        if (k > n - i) k = n - i;
        if (away(a + i)) memset((uint8_t *)dst + i, 0, k);
        else memcpy((uint8_t *)dst + i, (const void *)(a + i), k);
    }
    return 0;
}
void dm_guest_write_prepare(void *a, size_t n) { SAY("host writes %#zx+%#zx\n", (size_t)((uint8_t *)a - AT), n); pn_mem_dirty_before_write(a, n); }
static void on_fault(int sig, siginfo_t *i, void *c) { (void)c; if (!pn_mem_dirty_fault(i->si_addr, 0, 0)) { signal(sig, SIG_DFL); } }

// ---------- Vulkan: a buffer is its size, memory is a place in an arena ----------
#define ARENA ((uint8_t *)0xB00000000)
enum { ROOM = 64 << 20, SLOT = 1 << 20 };
static uint8_t g_slot[ROOM / SLOT];
static int g_buffers, g_memories, g_maps;
static int fails(int one_in) { return g_cfg % 4 == 1 && R(one_in) == 0; }
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *o) {
    (void)d; (void)a;
    SAY("buffer %#llx flags %u usage %#x sharing %d\n", (unsigned long long)i->size, i->flags, i->usage, i->sharingMode);
    if (fails(20)) return VK_ERROR_OUT_OF_HOST_MEMORY;
    g_buffers++;
    *o = (VkBuffer)(uintptr_t)i->size;
    return VK_SUCCESS;
}
static void destroy_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { (void)d; (void)a; g_buffers -= b != VK_NULL_HANDLE; }
static void requirements(VkDevice d, VkBuffer b, VkMemoryRequirements *r) {
    (void)d;
    r->size = ((uint64_t)(uintptr_t)b + 65535) & ~65535ull;
    r->alignment = 4096;
    r->memoryTypeBits = g_cfg % 7 == 3 ? 0x6 : g_cfg % 29 == 4 ? 0x10 : 0xf;
}
static VkResult allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) {
    (void)d; (void)a;
    const VkMemoryAllocateFlagsInfo *f = i->pNext;
    SAY("memory %#llx type %u flags %#x\n", (unsigned long long)i->allocationSize, i->memoryTypeIndex, f ? f->flags : 0);
    if (fails(20)) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    int n = (int)((i->allocationSize + SLOT - 1) / SLOT), at = 0;
    for (int k = 0; k < n; k++) if (g_slot[at + k]) { at += k + 1; k = -1; if (at + n > ROOM / SLOT) abort(); }
    memset(g_slot + at, 1, (size_t)n);
    g_slot[at] = (uint8_t)(n + 1);
    g_memories++;
    *o = (VkDeviceMemory)(ARENA + (size_t)at * SLOT);
    return VK_SUCCESS;
}
static void release(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *a) {
    (void)d; (void)a;
    if (!m) return;
    size_t at = (size_t)((uint8_t *)m - ARENA) / SLOT;
    memset(g_slot + at, 0, (size_t)g_slot[at] - 1);
    g_memories--;
}
static VkResult bind_buffer(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize o) { (void)d; (void)b; (void)m; (void)o; return fails(20) ? VK_ERROR_OUT_OF_DEVICE_MEMORY : VK_SUCCESS; }
static VkResult map(VkDevice d, VkDeviceMemory m, VkDeviceSize o, VkDeviceSize n, VkMemoryMapFlags f, void **p) {
    (void)d;
    SAY("map %#llx+%#llx %u\n", (unsigned long long)o, (unsigned long long)n, f);
    if (fails(20)) return VK_ERROR_MEMORY_MAP_FAILED;
    g_maps++;
    *p = (void *)m;
    return VK_SUCCESS;
}
static void unmap(VkDevice d, VkDeviceMemory m) { (void)d; (void)m; g_maps--; }
static VkDeviceAddress address(VkDevice d, const VkBufferDeviceAddressInfo *i) { (void)d; return 0x7000000000 + (uint64_t)(uintptr_t)i->buffer; }
static VkResult ranges(const char *what, uint32_t n, const VkMappedMemoryRange *r) {
    for (uint32_t i = 0; i < n; i++) SAY("%s %#zx: %#llx+%#llx\n", what, (size_t)((uint8_t *)r[i].memory - ARENA), (unsigned long long)r[i].offset, (unsigned long long)r[i].size);
    return fails(15) ? VK_ERROR_OUT_OF_HOST_MEMORY : VK_SUCCESS;
}
static VkResult flush(VkDevice d, uint32_t n, const VkMappedMemoryRange *r) { (void)d; return ranges("flush", n, r); }
static VkResult invalidate(VkDevice d, uint32_t n, const VkMappedMemoryRange *r) { (void)d; return ranges("invalidate", n, r); }

// ---------- The replay and its GPU ----------
typedef struct { uintptr_t lo, hi; VkBuffer buf; VkDeviceMemory mem; uint8_t *mapped; } seg;
static seg g_seg[NSEG * 2];
static int g_nseg;
typedef struct { uint64_t fence; uintptr_t at; size_t n; } job;   // what the GPU writes, once it is at that fence
static job g_job[4096];
static int g_njob;

static int add_seg(uintptr_t lo, uintptr_t hi) {
    seg s = {.lo = lo, .hi = hi};
    VkDeviceAddress a = 0;
    int ok = vka_shadow_alloc(lo, hi, &s.buf, &s.mem, &a, &s.mapped);
    SAY("segment %#zx+%#zx: %d at %#llx\n", (size_t)(lo - (uintptr_t)AT), (size_t)(hi - lo), ok, (unsigned long long)a);
    if (ok) g_seg[g_nseg++] = s;
    return ok;
}
static void drop_seg(int i, int waited) {
    seg s = g_seg[i];
    vka_shadow_free_seg(s.lo, s.hi, s.buf, s.mem, s.mapped, waited);
    g_seg[i] = g_seg[--g_nseg];
}
static void game_writes(uintptr_t at, size_t n) {
    for (size_t i = 0; i < n; i += 512) if (!away(at + i)) *(volatile uint64_t *)((at + i) & ~7ull) = rnd();
}
static void gpu_to(uint64_t fence) {   // the GPU runs up to that fence
    int w = 0;
    for (int j = 0; j < g_njob; j++) {
        if (g_job[j].fence > fence) { g_job[w++] = g_job[j]; continue; }
        for (int i = 0; i < g_nseg; i++) {
            uintptr_t lo = g_job[j].at, hi = lo + g_job[j].n;
            if (lo < g_seg[i].lo) lo = g_seg[i].lo;
            if (hi > g_seg[i].hi) hi = g_seg[i].hi;
            if (lo < hi) memset(g_seg[i].mapped + (lo - g_seg[i].lo), (int)(g_job[j].fence * 37 + lo / 64), hi - lo);
        }
    }
    g_njob = w;
}
static uint64_t hash(const uint8_t *p, size_t n) { uint64_t h = 7; for (size_t i = 0; i < n; i += 8) h = (h ^ *(const uint64_t *)(p + i)) * 0x9E3779B97F4A7C15ull; return h; }
static void state(void) {
    uint64_t slabs, syncs, skips, copied, hot, bytes, ns, h = 0;
    vka_shadow_stats(&slabs, &syncs, &skips, &copied, &hot, &ns);
    bytes = copied << 12;
    for (int i = 0; i < g_nseg; i++) h = h * 31 + hash(g_seg[i].mapped, g_seg[i].hi - g_seg[i].lo);
    SAY("  slabs %d syncs %d skips %d copied %d hot %d bytes %lld, copies %#llx", (int)slabs, (int)syncs, (int)skips, (int)copied, (int)hot, (long long)bytes, (unsigned long long)h);
    h = 0;
    for (size_t p = 0; p < ALL; p += HOST_PAGE) if (!g_away[p / HOST_PAGE]) h = h * 31 + hash(AT + p, HOST_PAGE);
    SAY(" guest %#llx; Vulkan %d %d %d\n", (unsigned long long)h, g_buffers, g_memories, g_maps);
}
static uintptr_t g_hot;   // a place written again and again, as a ring of uniforms is
static void any_range(uintptr_t *at, size_t *n) {
    *n = R(4) ? 1 + R(3 * 4096) : 1 + R(3 << 18);
    *at = (uintptr_t)AT + (R(3) ? g_hot - (uintptr_t)AT + R(1 << 18) : R(ALL));
    if (*at + *n > (uintptr_t)AT + ALL) *n = (uintptr_t)AT + ALL - *at;
}
static void submission(void) {
    uintptr_t at;
    size_t n;
    if (R(12) == 0) { SAY("discard\n"); vka_shadow_discard(); }
    vka_shadow_begin_sub();
    uint64_t fence = ++g_fence;
    job now[16];
    int k = 0;
    for (int parts = 1 + (int)R(3); parts--;) {
        for (int i = (int)R(6); i--;) { any_range(&at, &n); vka_shadow_note_read(at, n); }
        if (R(40) == 0) vka_shadow_note_read((uintptr_t)AT + R(ALL), (16 << 20) + R(2));
        if (R(200) == 0) vka_shadow_note_read_all();
        if (R(60) == 0) vka_shadow_note_read(R(2) ? 0 : ~0ull - 5, R(100));
        for (int i = (int)R(3); i-- && k < 16;) { any_range(&at, &n); vka_shadow_note_write(at, n); now[k++] = (job){fence, at, n}; }
        if (g_cfg % 3 || R(3) == 0) game_writes(g_hot + R(1 << 17), 1 + R(8192));
        if (R(8) == 0) { any_range(&at, &n); game_writes(at, n); }
        vka_shadow_sync_pre();
        if (parts && R(2)) vka_shadow_mark_pending(fence);
    }
    state();
    if (R(15) == 0) { vka_shadow_discard(); return; }
    SAY("commit %llu: %d\n", (unsigned long long)fence, vka_shadow_commit(fence));
    for (int i = 0; i < k && g_njob < 4096; i++) g_job[g_njob++] = now[i];
    vka_shadow_sync_pre();
}
static void retire(uint64_t fence) {
    gpu_to(fence);
    g_done = fence;
    vka_shadow_sync_post(fence);
    state();
}
static void steps(void) {
    static struct { size_t at, n; } track[4];
    for (int step = 0; step < 150; step++) {
        SAY("step %d\n", step);
        submission();
        if (g_fence > g_done && R(3)) retire(g_done + 1 + R(g_fence - g_done));
        if (R(30) == 0) g_hot = (uintptr_t)AT + R(ALL - (1 << 20));
        if (R(25) == 0) {   // a memory pool begins or ends
            int i = (int)R(4);
            if (track[i].n) { pn_mem_dirty_remove(AT + track[i].at, track[i].n); track[i].n = 0; }
            else { track[i].at = R(4) * (ALL / 4); track[i].n = (1 + R(4)) * (ALL / 4); if (track[i].at + track[i].n > ALL) track[i].n = ALL - track[i].at; pn_mem_dirty_add(AT + track[i].at, track[i].n); }
        }
        if (g_cfg % 6 == 2 && R(10) == 0) {   // the guest maps or unmaps pages
            size_t p = R(ALL / HOST_PAGE);
            g_away[p] ^= 1;
            if (g_away[p]) munmap(AT + p * HOST_PAGE, HOST_PAGE);
            else mmap(AT + p * HOST_PAGE, HOST_PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_FIXED, -1, 0);
        }
        if (R(20) == 0) {   // the GPU is idle: segments come, go and are joined
            retire(g_fence);
            uintptr_t lo = (uintptr_t)AT + R(NSEG) * SEG, hi = lo + SEG;
            int have = -1;
            for (int i = 0; i < g_nseg; i++) if (g_seg[i].lo < hi && g_seg[i].hi > lo) have = i;
            if (have < 0) add_seg(lo, hi - R(3) * 4096 - (R(5) ? 0 : 100));
            else if (R(2)) drop_seg(have, R(20) != 0);
            else {
                lo = (uintptr_t)AT;
                hi = lo + SEG * (2 + R(3));
                int before = g_nseg, all_in = 1;
                for (int i = 0; i < before; i++) all_in &= g_seg[i].hi <= hi || g_seg[i].lo >= hi;
                if (all_in && add_seg(lo, hi)) for (int i = before - 1; i >= 0; i--) if (g_seg[i].lo < hi) { vka_shadow_note_read(g_seg[i].lo, 5000); seg s = g_seg[i]; vka_shadow_free_seg(s.lo, s.hi, s.buf, s.mem, s.mapped, 1); memmove(g_seg + i, g_seg + i + 1, (size_t)(--g_nseg - i) * sizeof *g_seg); }
            }
            state();
        }
        if (R(60) == 0) { atomic_store(&g_live.shadow_cached, (int)R(3) - 1); atomic_store(&g_live.dirty_chunk, (int)R(3) - 1); }
        if (R(90) == 0) { g_strategy = g_strategy == VKA_MEM_SHADOW ? VKA_MEM_PLACED : VKA_MEM_SHADOW; vka_shadow_init(); SAY("on %d\n", vka_shadow_on()); }
        if (R(40) == 0) {   // a capture, and the captured frame again
            retire(g_fence);
            vka_shadow_cap_prepare();
            for (int i = 0; i < 40; i++) {
                size_t at = R(ALL), n = R(4096 - at % 4096 + 1);
                const uint8_t *p = vka_shadow_cap_page((uintptr_t)AT + at, n);
                SAY("page %#zx+%zu: %#zx\n", at, n, p ? (size_t)(p - ARENA) : 1);
            }
            if (R(2)) vka_shadow_replay_reset();
        }
    }
}
static void run(int cfg) {
    char name[32];
    snprintf(name, sizeof name, "log%d", cfg);
    if (!freopen(name, "w", stderr)) _exit(3);
    setvbuf(stderr, NULL, _IOLBF, 1 << 16);
    g_cfg = cfg;
    rs = 0x9E3779B97F4A7C15ull * (uint64_t)(cfg + 1);
    int prot = PROT_READ | PROT_WRITE, how = MAP_PRIVATE | MAP_ANON | MAP_FIXED;
    if (mmap(AT, ALL, prot, how, -1, 0) != AT || mmap(ARENA, ROOM, prot, how, -1, 0) != ARENA) _exit(4);
    struct sigaction sa = {.sa_sigaction = on_fault, .sa_flags = SA_SIGINFO};
    sigaction(SIGSEGV, &sa, NULL);
    sigaction(SIGBUS, &sa, NULL);
    PnMemDirtySetup setup = {.block_kb = 64, .block_at = cfg % 2 ? 0 : 1 << 20, .fault_run_kb = cfg % 3 == 1 ? 128 : 0, .skip_chunks = vka_dirty_chunk_skip};
    pn_mem_dirty_start(&setup);
    static const uint32_t types[4][4] = {{7, 7, 15, 11}, {7, 3, 6, 10}, {1, 6, 14, 10}, {15, 7, 6, 11}};
    V.dev = (VkDevice)(uintptr_t)1;
    V.bda = cfg % 3 != 0;
    V.memp.memoryTypeCount = 4;
    for (int i = 0; i < 4; i++) V.memp.memoryTypes[i].propertyFlags = types[cfg % 4][i];
    V.guest_type = cfg % 9 == 8 ? UINT32_MAX : (uint32_t)(cfg % 3);
    V.props.limits.nonCoherentAtomSize = (uint64_t[]){64, 1, 256, 0, 4096}[cfg % 5];
    vk.vkCreateBuffer = create_buffer; vk.vkDestroyBuffer = destroy_buffer; vk.vkGetBufferMemoryRequirements = requirements;
    vk.vkAllocateMemory = allocate; vk.vkFreeMemory = release; vk.vkBindBufferMemory = bind_buffer; vk.vkMapMemory = map; vk.vkUnmapMemory = unmap;
    vk.vkGetBufferDeviceAddress = address; vk.vkFlushMappedMemoryRanges = flush; vk.vkInvalidateMappedMemoryRanges = invalidate;
    atomic_store(&g_live.shadow_cached, -1);
    atomic_store(&g_live.dirty_chunk, -1);
    g_hot = (uintptr_t)AT + (1 << 20);
    game_writes((uintptr_t)AT, ALL);
    vka_shadow_init();
    for (int i = 0; i < NSEG; i++) if (R(4)) add_seg((uintptr_t)AT + (size_t)i * SEG, (uintptr_t)AT + (size_t)(i + 1) * SEG);
    pn_mem_dirty_add(AT, ALL);
    steps();
    fflush(stderr);
    _exit(0);
}
int main(int argc, char **argv) {
    int n = argc > 1 ? atoi(argv[1]) : 20, bad = 0;
    for (int i = 0, left = 0; i < n || left; left--) {
        for (; i < n && left < 4; i++, left++) if (!fork()) run(i);
        int st = 0;
        wait(&st);
        if (st) { printf("a configuration ended with status %#x\n", st); bad = 1; }
    }
    return bad;
}
