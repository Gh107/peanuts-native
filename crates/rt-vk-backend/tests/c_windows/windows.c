// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// What the windows over virtual pools (vka_mem.c vka_vwin_run) use of the replay, small enough to run without one, and random worlds for them (generate.py):
// virtual pools whose pages move, segments that come and go, drivers that refuse, all of it from one series of numbers
#define _GNU_SOURCE
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>
#include <vulkan/vulkan_core.h>
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include "pn_memory.h"
#include "pn_texture.h"
#ifdef NEW
#include "pn_vk_backend.h"
#endif

static uint64_t sum = 0xcbf29ce484222325, events;
static int loud;
static void put(uint64_t w) { sum = (sum ^ w) * 0x100000001b3; sum ^= sum >> 32; }
static void event(const char *what, int n, ...) {
    va_list a;
    va_start(a, n);
    events++;
    for (const char *s = what; *s; s++) put((uint8_t)*s);
    if (loud) printf("  %s", what);
    for (int i = 0; i < n; i++) { uint64_t v = va_arg(a, uint64_t); put(v); if (loud) printf(" %#llx", (unsigned long long)v); }
    if (loud) puts("");
    va_end(a);
}
#define N_(a, b, c, d, e, f, g, h, n, ...) n
#define EVENT(what, ...) event(what, N_(__VA_ARGS__, 8, 7, 6, 5, 4, 3, 2, 1), __VA_ARGS__)
#define U(x) ((uint64_t)(uintptr_t)(x))
static void line(char kind, const char *format, ...) {
    char text[1024];
    va_list a;
    va_start(a, format);
    vsnprintf(text, sizeof text, format, a);
    va_end(a);
    event(text, 1, (uint64_t)kind);
}
#define VLOG(...) line('.', __VA_ARGS__)
#define VRED(...) line('!', __VA_ARGS__)
#define VRED_ONCE(...) do { static _Atomic int once_; if (atomic_fetch_add(&once_, 1) < 2) VRED(__VA_ARGS__); } while (0)

static uint64_t seed;
static uint64_t next(void) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return seed * 0x2545F4914F6CDD1D >> 11; }
static uint64_t below(uint64_t n) { return next() % n; }

// ---------- the world ----------
enum { PAGE = 4096, GRANULE = 65536, GRANULES = 4096, SEGMENTS = 128 };
static const uint64_t VIRTUAL = 0x8000000000, PHYSICAL = 0x1000000000, SEGMENT = 4u << 20;
static uint64_t to[GRANULES];   // where each granule of the virtual pool is mapped, 0 = nowhere
typedef struct { uintptr_t lo, hi; VkDeviceMemory mem; VkBuffer buf; VkDeviceAddress bda; int refs, fd_alias; VkDeviceSize boff; uint8_t *shadow; uint8_t drop_pages; } seg_t;
static seg_t seg[SEGMENTS];   // a segment for each 4 MiB; lo 0: not placed
static uint64_t gen_segments = 1, gen_pools = 1, batches = 1, handles = 0x1000;
static int hang, replay_thread = 1, strategy, tier, batch_refused, refuse_buffer, refuse_memory, types_kind, alignment, fd, shadow;
static PnLiveControls *live;
static struct { VkDevice dev; int sparse_buf, fd_alias; uint32_t guest_type; } V = {(VkDevice)0x77, 1, 0, 3};

static void place(uint64_t at) {
    uint64_t i = (at - PHYSICAL) / SEGMENT;
    if (i >= SEGMENTS || seg[i].lo) return;
    handles += 0x10;
    uint64_t lo = PHYSICAL + i * SEGMENT;
    seg[i] = (seg_t){.lo = lo, .hi = lo + SEGMENT, .mem = (VkDeviceMemory)(uintptr_t)(handles + 1), .buf = (VkBuffer)(uintptr_t)(handles + 2), .boff = below(4) ? 0 : below(3) * 0x8000};
    if (shadow) seg[i].shadow = (uint8_t *)1;
    gen_segments++;
}
static const seg_t *lookup(uintptr_t a, seg_t *tmp) {
    uint64_t i = (a - PHYSICAL) / SEGMENT;
    if (a < PHYSICAL || i >= SEGMENTS || !seg[i].lo) return NULL;
    *tmp = seg[i];
    return tmp;
}
static int vka_addr(uint64_t addr, uint64_t len, VkBuffer *b, VkDeviceSize *o, VkDeviceAddress *d) {
    (void)b, (void)o, (void)d;
    seg_t tmp;
    const seg_t *g = lookup(addr, &tmp);
    return g && addr + len <= g->hi;
}
static uint64_t nvn_sparse_run(uint64_t addr, uint64_t len, uint64_t *physical) {
    if (addr < VIRTUAL || addr >= VIRTUAL + (uint64_t)GRANULES * GRANULE) return 0;
    uint64_t i = (addr - VIRTUAL) / GRANULE, in = (addr - VIRTUAL) % GRANULE, n = GRANULE - in;
    if (!to[i]) return 0;
    *physical = to[i] + in;
    for (; n < len && i + 1 < GRANULES && to[i + 1] == to[i] + GRANULE; i++) n += GRANULE;
    return n < len ? n : len;
}
static uint64_t vka_gpu_addr_run(uint64_t addr, uint64_t len, VkBuffer *buf, VkDeviceSize *off) {
    uint64_t physical = addr, n = len;
    seg_t tmp;
    if (addr >= VIRTUAL && !(n = nvn_sparse_run(addr, len, &physical))) return 0;
    const seg_t *g = lookup(physical, &tmp);
    if (!g) return 0;
    *buf = g->buf, *off = physical - g->lo + g->boff;
    return g->hi - physical < n ? g->hi - physical : n;
}
static void gpb_pool_need(const void *addr, uint64_t len, const char *why) {
    EVENT(why, U(addr), len);
    for (uint64_t at = U(addr) / SEGMENT * SEGMENT; at < U(addr) + len; at += SEGMENT) if (below(16)) place(at);
}
typedef struct { uint64_t seg, sparse; } vka_gmem_gen_t;
static vka_gmem_gen_t vka_gmem_gen(void) { return (vka_gmem_gen_t){gen_segments, gen_pools}; }
static int vka_hung(void) { return hang; }
static int vka_shadow_on(void) { return shadow; }
static int vks_timeline(void) { return 1; }
static void vka_shadow_note_read(uint64_t addr, uint64_t len) { EVENT("read", addr, len); }
static void vka_shadow_note_write(uint64_t addr, uint64_t len) { EVENT("written", addr, len); }
static int vks_buf_bind(VkBuffer b, VkDeviceSize at, VkDeviceSize n, VkDeviceMemory m, VkDeviceSize o) { EVENT("bind", U(b), at, n, U(m), o); return 1; }
static _Thread_local int vka_scr_up;
static void vka_enc_sync(void) { EVENT("sync", 0ull); }
static VkCommandBuffer vka_up_begin(void) { EVENT("batch", batches); return batch_refused ? NULL : (VkCommandBuffer)0xba7c; }
static void vka_up_end(void) { EVENT("batch end", batches); }
static void vka_up_stats(uint64_t *n, uint64_t *w, double *ms) { (void)w, (void)ms; *n = batches; }
static uint32_t vka_mem_type(uint32_t bits, uint32_t want, uint32_t avoid) {
    (void)avoid;
    if (want) return bits >> 1 & 1 ? 1 : UINT32_MAX;
    return bits ? (uint32_t)__builtin_ctz(bits) : UINT32_MAX;
}
static uint64_t vka_retire_fence(void) { return 42; }
static void vka_after(uint64_t fence, void (*done)(void *), void *arg) { EVENT("after", fence); done(arg); }
static void vka_barrier_at(VkCommandBuffer cb, const char *file, int at) { (void)file, (void)at; EVENT("barrier", U(cb)); }
#define vka_barrier(cb) vka_barrier_at(cb, "", 0)
static bool on_replay_thread(void) { return replay_thread; }
static enum PnMemChoice mem_strategy_kind(void) { return strategy ? PnMemChoice_ExportedAlias : PnMemChoice_PlacedMap; }
static enum PnRamTier mem_ram_tier(void) { return tier == 0 ? PnRamTier_LowMem : tier == 1 ? PnRamTier_Mid : PnRamTier_High; }
#define MEM_CFG_BOOL(field, def) (def)
#define MEM_LIVE_I32(field, def) ((int)atomic_load(&live->field))

// ---------- Vulkan ----------
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *b) {
    EVENT("vkCreateBuffer", U(d), i->sType, U(i->pNext), i->flags, i->size, i->usage, i->sharingMode + U(a));
    if (refuse_buffer && !below(2)) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    *b = (VkBuffer)(uintptr_t)(handles += 0x10);
    return VK_SUCCESS;
}
static void destroy_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { (void)a; EVENT("vkDestroyBuffer", U(d), U(b)); }
static void requirements(VkDevice d, VkBuffer b, VkMemoryRequirements *r) {
    static const uint32_t TYPES[] = {0xff, 0xfd, 0xf5, 0x02, 0x08, 0};
    EVENT("vkGetBufferMemoryRequirements", U(d), U(b));
    *r = (VkMemoryRequirements){U(b) * 3, alignment == 2 ? 0 : alignment ? 3 * GRANULE : GRANULE, TYPES[types_kind]};
}
static VkResult allocate(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *m) {
    EVENT("vkAllocateMemory", U(d), i->sType, U(i->pNext) + U(a), i->allocationSize, i->memoryTypeIndex);
    if (refuse_memory == 1) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    *m = (VkDeviceMemory)(uintptr_t)(handles += 0x10);
    return VK_SUCCESS;
}
static void free_memory(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *a) { (void)a; EVENT("vkFreeMemory", U(d), U(m)); }
static VkResult bind_memory(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize o) { EVENT("vkBindBufferMemory", U(d), U(b), U(m), o); return refuse_memory == 2 ? VK_ERROR_UNKNOWN : VK_SUCCESS; }
static void copy_buffer(VkCommandBuffer cb, VkBuffer s, VkBuffer d, uint32_t n, const VkBufferCopy *c) { EVENT("vkCmdCopyBuffer", U(cb), U(s), U(d), n, c->srcOffset, c->dstOffset, c->size); }
static void fill_buffer(VkCommandBuffer cb, VkBuffer b, VkDeviceSize o, VkDeviceSize n, uint32_t v) { EVENT("vkCmdFillBuffer", U(cb), U(b), o, n, v); }
static void pipeline_barrier(VkCommandBuffer cb, VkPipelineStageFlags s, VkPipelineStageFlags d, VkDependencyFlags f, uint32_t n, const VkMemoryBarrier *b, uint32_t nb, const VkBufferMemoryBarrier *bb, uint32_t ni, const VkImageMemoryBarrier *ib) {
    EVENT("vkCmdPipelineBarrier", U(cb), s, d, f + n + nb + ni, b->sType, U(b->pNext) + U(bb) + U(ib), b->srcAccessMask, b->dstAccessMask);
}
static struct {
    PFN_vkCreateBuffer vkCreateBuffer; PFN_vkDestroyBuffer vkDestroyBuffer; PFN_vkGetBufferMemoryRequirements vkGetBufferMemoryRequirements; PFN_vkAllocateMemory vkAllocateMemory;
    PFN_vkFreeMemory vkFreeMemory; PFN_vkBindBufferMemory vkBindBufferMemory; PFN_vkCmdCopyBuffer vkCmdCopyBuffer; PFN_vkCmdFillBuffer vkCmdFillBuffer; PFN_vkCmdPipelineBarrier vkCmdPipelineBarrier;
} vk = {create_buffer, destroy_buffer, requirements, allocate, free_memory, bind_memory, copy_buffer, fill_buffer, pipeline_barrier};
#ifndef NEW
typedef struct { VkBuffer buf; VkDeviceMemory mem; } seg_defer_t;
static void seg_free_defer_cb(void *arg) {
    seg_defer_t *d = arg;
    if (d->buf) vk.vkDestroyBuffer(V.dev, d->buf, NULL);
    if (d->mem) vk.vkFreeMemory(V.dev, d->mem, NULL);
    free(d);
}
#endif

//CUT

#ifdef NEW
static void never(void) { puts("a callback the windows do not know"); exit(3); }
static void say(const char *s) { VLOG("%s", s); }
static void say_red(const char *s) { VRED("%s", s); }
static int red_repeat(void) { return 2; }
static uint64_t batch_count(void) { return batches; }
static void device(void) {
    static PnVkbTexHost host;
    static PnVkbTexDevice dev;
    void (*all)(void) = never;
    for (size_t i = 0; i < sizeof host / sizeof all; i++) memcpy((char *)&host + i * sizeof all, &all, sizeof all);
    for (size_t i = 0; i < sizeof dev.fns / sizeof all; i++) memcpy((char *)&dev.fns + i * sizeof all, &all, sizeof all);
    host.log = say, host.red = say_red, host.red_repeat = red_repeat, host.after = vka_after, host.retire_fence = vka_retire_fence, host.memory_type = vka_mem_type;
    host.barrier = (void (*)(void *, const char *, int))vka_barrier_at, host.gpu_run = (uint64_t (*)(uint64_t, uint64_t, uint64_t *, uint64_t *))vka_gpu_addr_run;
    host.storage_written = vka_shadow_note_write, host.upload.batches = batch_count;
    dev.device = V.dev, dev.live = live;
#define FN(f) (PnVkbFn)vk.f
    dev.fns.create_buffer = FN(vkCreateBuffer), dev.fns.destroy_buffer = FN(vkDestroyBuffer), dev.fns.buffer_requirements = FN(vkGetBufferMemoryRequirements);
    dev.fns.allocate_memory = FN(vkAllocateMemory), dev.fns.free_memory = FN(vkFreeMemory), dev.fns.bind_buffer_memory = FN(vkBindBufferMemory);
    dev.fns.cmd_copy_buffer = FN(vkCmdCopyBuffer), dev.fns.cmd_fill_buffer = FN(vkCmdFillBuffer), dev.fns.cmd_pipeline_barrier = FN(vkCmdPipelineBarrier);
    if (!pn_vkb_tex_init(&host, &dev)) exit(4);
}
#else
static void device(void) {}
#endif

// ---------- the steps ----------
static void map(void) {   // some granules of the virtual pool go elsewhere: in one run, or each to a place of its own; now and then not to a granule's start, which no sparse buffer can bind
    uint64_t at = below(GRANULES), n = 1 + below(below(4) ? 24 : 600), run = below(3), odd = below(24) ? 0 : (1 + below(15)) * PAGE, base = below(SEGMENTS * (SEGMENT / GRANULE));
    for (uint64_t i = 0; i < n && at + i < GRANULES; i++) {
        uint64_t p = (run ? base + i : below(SEGMENTS * (SEGMENT / GRANULE))) % (SEGMENTS * (SEGMENT / GRANULE) - 1);
        to[at + i] = below(20) ? PHYSICAL + p * GRANULE + odd : 0;
    }
    gen_pools++;
}
static void conditions(void) {
    static const int MIRROR[] = {-1, -1, -1, 0, 1};
    atomic_store(&live->vmirror, MIRROR[below(5)]);
    hang = !below(40), replay_thread = below(8) != 0, batch_refused = !below(8), refuse_buffer = !below(8), refuse_memory = below(10) < 2 ? 1 + (int)below(2) : 0;
    types_kind = below(3) ? 0 : (int)below(6), alignment = below(4) ? 0 : (int)below(3), vka_scr_up = !below(12);
}
static void world(uint64_t number, int steps) {
    seed = number * 0x9E3779B97F4A7C15 | 1;
    for (int i = 0; i < 8; i++) next();
    live = calloc(1, sizeof *live);
    V.sparse_buf = below(3) != 0, V.guest_type = below(10) ? 3 : UINT32_MAX;
    strategy = !below(5), V.fd_alias = strategy && below(2), shadow = !below(6), tier = (int)below(3);
    device();
    conditions();
    for (int i = 0; i < 12; i++) map();
    for (int step = 0; step < steps; step++) {
        if (loud) printf("step %d\n", step);
        if (!below(6)) map();
        if (!below(10)) { uint64_t i = below(SEGMENTS); if (seg[i].lo) seg[i].lo = 0, gen_segments++; else place(PHYSICAL + i * SEGMENT); }
        if (!below(12)) conditions();
        if (!below(5)) batches++;
        // few places, so that windows are met again
        static uint64_t place_at[6], place_len[6];
        uint64_t p = below(6);
        if (!place_len[p] || !below(60)) {
            place_at[p] = VIRTUAL + below(GRANULES - 1200) * GRANULE + (below(3) ? 0 : below(16) * PAGE);
            place_len[p] = 256 * (1 + below(256)) << below(below(3) ? 8 : 13);
        }
        uint64_t inside = below(3) ? 0 : below(place_len[p] / 256) * 256, addr = place_at[p] + inside, len = place_len[p] - inside;
        if (!below(20)) addr = PHYSICAL + below(SEGMENTS * SEGMENT), len = 256 * (1 + below(4096));   // in no virtual pool
        if (!below(50)) len = 0;
        int writes = !below(3), need = 7;
        VkCommandBuffer cb = below(2) ? (VkCommandBuffer)0xcb : NULL;
        switch (below(8)) {
        case 0: case 1: case 2: {
            VkBuffer b = (VkBuffer)0x5a;
            VkDeviceSize o = 0xa5;
            uint64_t r = vka_vwin_run(addr, len, writes, &b, &o);
            EVENT("run", addr, len, writes, r, U(b), o);
            break;
        }
        case 3: case 4: case 5: {
            int r = vka_vwin_prep(cb, addr, len, writes, below(9) ? &need : NULL);
            EVENT("prepare", U(cb), addr, len, writes, r, need);
            break;
        }
        case 6: vka_vwin_flush_dirty(cb); break;
        default: if (!below(2)) pn_mem_vw_invalidate_gathered();
        }
        EVENT("dirty", vka_vwin_any_dirty());
    }
}
// ---------- scenes with a known end ----------
static void expect(const char *what, uint64_t is, uint64_t wanted) {
    if (is == wanted) return;
    printf("%s: %#llx, not %#llx\n", what, (unsigned long long)is, (unsigned long long)wanted);
    exit(5);
}
static uint64_t run(int writes) {
    VkBuffer b = NULL;
    VkDeviceSize o = 7;
    uint64_t n = vka_vwin_run(VIRTUAL + 0x8000, 0x30000, writes, &b, &o);
    expect("a window's buffer comes with its range", n ? b != NULL && o == 0 : b == NULL && o == 7, 1);
    return n;
}
static void scene(int number) {   // a range of 4 granules, each mapped to a segment of its own
    const VkCommandBuffer cb = (VkCommandBuffer)0xcb;
    const uint64_t at = VIRTUAL + 0x8000, all = 0x30000;
    int need = 0;
    seed = 5, live = calloc(1, sizeof *live), tier = 1;
    atomic_store(&live->vmirror, -1);
    device();
    for (int i = 0; i < 4; i++) place(PHYSICAL + 2 * i * SEGMENT), to[i] = PHYSICAL + 2 * i * SEGMENT;
    for (int i = 0; i < SEGMENTS; i++) seg[i].boff = 0;
    if (number == 0) {   // mirrors, where no sparse buffer can be bound
        V.sparse_buf = 0;
        atomic_store(&live->vmirror, 0), expect("mirrors are off", run(0), 0);
        atomic_store(&live->vmirror, 1), replay_thread = 0, expect("another thread has no batch to copy in", run(0), 0);
        atomic_store(&live->vmirror, -1), replay_thread = 1, expect("a mirror is not written before it is filled in the commands", run(1), 0);
        expect("it is read once it is copied", run(0), all);
        batches++, batch_refused = 1, expect("there is no batch", run(0), 0);
        batch_refused = 0, atomic_store(&live->vmirror, 0), expect("mirrors are off again", run(0), 0);
        atomic_store(&live->vmirror, -1), expect("a write asks for the fill", vka_vwin_prep(NULL, at, all, 1, &need) && need, 1);
        expect("nothing is asked for with a command buffer", vka_vwin_prep(cb, at, all, 1, &need) || need, 0);
        expect("it is written then", run(1), all), expect("and is ahead of the memory", vka_vwin_any_dirty(), 1);
        vka_vwin_flush_dirty(NULL), expect("without a command buffer it stays so", vka_vwin_any_dirty(), 1);
        vka_vwin_flush_dirty(cb), expect("until it is copied back", vka_vwin_any_dirty(), 0);
        pn_mem_vw_invalidate_gathered(), expect("changed memory: not written before the next fill", run(1), 0);
    } else if (number == 1) {   // a sparse window; the start of a range is not a granule's, so a memory offset has to be as far into one
        for (int i = 0; i < 4; i++) to[i] += i ? 0 : 0x8000;
        to[1] = to[2] = to[3] = 0, gen_pools++;
        expect("a sparse window with one piece", run(0) && run(1), 1);
        hang = 1, expect("the GPU hangs", run(0), 0);
    } else {   // a sparse window whose pieces the driver cannot bind becomes a mirror
        expect("the pieces are copied instead", run(0), all), expect("again", run(0), all);
        atomic_store(&live->vmirror, 0), expect("mirrors are off", run(0), 0);
        atomic_store(&live->vmirror, -1), replay_thread = 0, expect("another thread", run(0), 0);
        replay_thread = 1, expect("not written before the fill", run(1), 0);
        vka_vwin_prep(cb, at, all, 1, &need), expect("and then", run(1), all);
    }
}
int main(int argc, char **argv) {
    if (argc > 2) { loud = 1; world(strtoull(argv[1], NULL, 10), atoi(argv[2])); return 0; }
    enum { SCENES = 3 };
    for (uint64_t i = 1; i <= 400 + SCENES; i++) {   // a process each, as the table is the process's
        fflush(stdout);
        pid_t child = fork();
        if (!child) { if (i > 400) scene((int)i - 401); else world(i, 400); printf("%llu %016llx %llu\n", (unsigned long long)i, (unsigned long long)sum, (unsigned long long)events); fflush(stdout); _exit(0); }
        int status;
        waitpid(child, &status, 0);
        if (status) { printf("%llu stopped: %#x\n", (unsigned long long)i, status); fflush(stdout); return 1; }
    }
    return 0;
}
