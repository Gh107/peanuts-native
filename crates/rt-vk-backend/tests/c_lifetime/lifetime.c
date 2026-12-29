// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The replay around the texture cache's image lifetimes, small enough to run without one, and what happens in it (generate.py)
#define _GNU_SOURCE
#define PN_HAS_RT_MEMORY 1
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <vulkan/vulkan_core.h>
#include "nvn_obj.h"
#include "nvn_dirty.h"
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include "pn_memory.h"
#ifdef NEW
#include "pn_nvn.h"
#endif
#include "pn_texture.h"
#include "pn_vk_backend.h"

static uint64_t seed, sum = 0xcbf29ce484222325;
static int slots_only;   // the sums leave the slots out: which of them are written changed
static uint32_t below(uint32_t n) { seed ^= seed << 13, seed ^= seed >> 7, seed ^= seed << 17; return (uint32_t)((seed >> 20) % n); }
static void put(uint64_t w) { sum = (sum ^ w) * 0x9e3779b97f4a7c15; sum ^= sum >> 32; }
static void log_line(const char *format, ...) {
    char text[512];
    va_list a;
    va_start(a, format);
    vsnprintf(text, sizeof text, format, a);
    va_end(a);
    if (!strncmp(text, "memory lifetime table", 21)) return;   // (rt-memory's own, whose words change with it)
    if (!strncmp(text, "ctl: GPU-written images unused", 30)) return;   // (census diagnostic added later)
    if (!strncmp(text, "dead GPU-written evicted total", 30)) return;   // (cumulative evicted counter diagnostic)
    for (char *s = text; *s; s++) {
        if (!strncmp(s, "0x", 2)) strtoull(s, &s, 16);   // (an address)
        put((uint8_t)*s);
    }
}
#define VLOG(...) log_line(__VA_ARGS__)
#define VRED(...) log_line(__VA_ARGS__)
#define VRED_ONCE(...) do { static int once_; if (!once_++) log_line(__VA_ARGS__); } while (0)

// The configuration
static struct PnLiveControls live;
static const struct { int mem_lifetime; } profile;
static const typeof(profile) *vka_hal_get(void) { return &profile; }
#define TEX_LIVE_BOOL(f, def) ((int)atomic_load(&live.f))
#define TEX_LIVE_I32(f, def) atomic_load(&live.f)
#define TEX_LIVE_U32(f, def) atomic_load(&live.f)
#define TEX_LIVE_F32(f, def) (((union { uint32_t w; float f; }){atomic_load(&live.f)}).f)
#define TEX_DBG_BIT_EAGER_TEX (UINT64_C(1) << 41)
#define TEX_DBG_BIT_MEMLOG_IMG (UINT64_C(1) << 43)
#define TEX_DBG_ON(bit) ((atomic_load(&live.debug_flags) & (bit)) != 0)
#define TEX_DBG_LIVE_BOOL(bit, f, def) (TEX_DBG_ON(bit) && atomic_load(&live.f))
static int fresh_rule = 1, linger_rule = 1;
#define TEX_CFG_BOOL(f, def) linger_rule
#define TEX_CFG_I32(f, def) fresh_rule
#define PN_HAS_RT_CONFIG 1
static int gates = 1;
static int tex_epoch_default(uint32_t gate) { return gates; }
#define MEM_SH(...) do { if (atomic_load(&live.mem_shadow) || pn_mem_switch_on(atomic_load(&live.mem_lifetime), profile.mem_lifetime)) { __VA_ARGS__; } } while (0)

// The fences: `last` is the newest reserved, `done` what the GPU finished. With the slots the game is ahead of the replay: `recorded` is the submission's that is
// recorded, and `replayed` the same from its first command on, 0 at its start (vka_exec.c g_cur_fence)
static uint64_t frame = 1, last = 1, done, recorded = 1, replayed;
static uint64_t vka_frame(void) { return frame; }
static uint64_t vka_done(void) { return done; }
static uint64_t vka_fence_last(void) { return last; }
static uint64_t vka_retire_fence(void) { return !slots_only ? last : replayed ? replayed : last + 1; }
static struct { uint64_t fence; void (*end)(void *); void *arg; } waits[1 << 12];
static int nwaits;
static void goes(vka_img *im);
static void vka_after(uint64_t fence, void (*end)(void *), void *arg) {
    put(1); put(fence);
    goes(arg);
    if (fence <= done) { end(arg); return; }
    if (nwaits == sizeof waits / sizeof *waits) abort();
    waits[nwaits++] = (typeof(*waits)){fence, end, arg};
}
static void finished(uint64_t to) {
    done = to;
    int k = 0;
    for (int i = 0; i < nwaits; i++) if (waits[i].fence <= done) waits[i].end(waits[i].arg); else waits[k++] = waits[i];
    nwaits = k;
}

// Views: whose slot may name one that goes is what this is about
enum { VIEWS = 1 << 20, IDS = 200 };
static uint8_t goes_with[VIEWS];   // the view's image was let go of: 1, and it is destroyed: 2
static uint64_t table_differs;
static uint32_t views_made, slots_written, slots_wrong, submissions, zeros_made;
static uint32_t slot_view[2][IDS];
static int no_image, no_view;   // the device has no memory for another one just now
static uint8_t is_zeros[VIEWS], has_zeros[2][16][64][2];   // a view of zeros, and which kinds of registrations got one
static uint32_t rests_bound, rests_freed, slots_waited;
static void kind_of_slot(int storage, int id, uint8_t **had);
static void goes(vka_img *im) {
#ifdef NEW
    for (PnTexView *v = im->views; v; v = v->next)
#else
    for (struct { void *next; VkImageView v; } *v = im->views; v; v = v->next)
#endif
        goes_with[(uintptr_t)v->v] = 1;
}
static void destroy_view(VkDevice d, VkImageView v, const VkAllocationCallbacks *a) { put(2); put((uintptr_t)v); if (goes_with[(uintptr_t)v] == 2) abort(); goes_with[(uintptr_t)v] = 2; }
static void destroy_image(VkDevice d, VkImage i, const VkAllocationCallbacks *a) { put(3); put((uintptr_t)i); }
static void update_sets(VkDevice d, uint32_t n, const VkWriteDescriptorSet *w, uint32_t nc, const VkCopyDescriptorSet *c) {
    for (; n--; w++) {
        if (!w->pImageInfo->imageView || w->dstArrayElement >= IDS) abort();   // Qualcomm's driver reads through a null view
        uint32_t view = (uint32_t)(uintptr_t)w->pImageInfo->imageView;
        uint8_t *had;
        slot_view[w->dstBinding == 2][w->dstArrayElement] = view;
        kind_of_slot(w->dstBinding == 2, (int)w->dstArrayElement, &had);
        if (is_zeros[view]) *had = 1;
        slots_written++;
    }
}
static VkResult create_view(VkDevice d, const VkImageViewCreateInfo *i, const VkAllocationCallbacks *a, VkImageView *o) {
    if (i && no_view) return VK_ERROR_OUT_OF_HOST_MEMORY;
    *o = (VkImageView)(uintptr_t)++views_made;
    if (i) zeros_made++, is_zeros[views_made] = 1;
    return VK_SUCCESS;
}
static VkResult create_image(VkDevice d, const VkImageCreateInfo *i, const VkAllocationCallbacks *a, VkImage *o) { static uintptr_t made = 1 << 30; if (no_image) return VK_ERROR_OUT_OF_DEVICE_MEMORY; *o = (VkImage)++made; return VK_SUCCESS; }
static void image_requirements(VkDevice d, VkImage i, VkMemoryRequirements *r) { *r = (VkMemoryRequirements){4096, 4096, 1}; }
static void barrier(void) {}
static void clear(void) {}
static VkResult format_properties(VkPhysicalDevice p, VkFormat f, VkImageType t, VkImageTiling l, VkImageUsageFlags u, VkImageCreateFlags c, VkImageFormatProperties *o) {
    *o = (VkImageFormatProperties){{16384, 16384, 2048}, 15, 2048, f == VK_FORMAT_R8G8B8A8_UNORM ? 5 : 1, 1u << 31};
    return VK_SUCCESS;
}

// The system's and the device's memory, which come and go
static PnMemorySample memory_now = {11ull << 30, 4ull << 30, 0, 0};
static PnMemorySample memory_sample(bool pressure) { PnMemorySample m = memory_now; if (!pressure) m.some = m.full = -1; return m; }
#define pn_hal_memory_sample memory_sample
static uint8_t trim_now;
static uint8_t trim_advice(void) { return trim_now; }
#define pn_hal_live_cache_trim trim_advice
static uint32_t budget_mb = 768;
static uint64_t vka_hal_tex_cache_cap_bytes(uint64_t available, int pressed) { return budget_mb == 768 ? 0 : (uint64_t)(slots_only && (pressed || available < 1536ull << 20) ? 1024 : budget_mb) << 20; }
static uint32_t vka_hal_tex_cache_budget_mb(void) { return budget_mb; }
static uint32_t vka_hal_mem_avail_mb(void) { return (uint32_t)(memory_now.available >> 20); }
static uint64_t vka_fileback_bytes(void) { return 30 << 20; }
static int img_fb_avail_on(void) { return 1; }
static int movie;
static int dm_movie_playing(void) { return movie; }
static uint64_t clock_ns;
static uint64_t now_ns(void) { return clock_ns += 90000; }
static uint64_t heap_budget = 6ull << 30;
static void memory_properties(VkPhysicalDevice d, VkPhysicalDeviceMemoryProperties2 *p) {
    VkPhysicalDeviceMemoryBudgetPropertiesEXT *b = p->pNext;
    b->heapBudget[1] = heap_budget, b->heapUsage[1] = heap_budget / 3;
}
static PFN_vkVoidFunction instance_function(VkInstance i, const char *name) { return (PFN_vkVoidFunction)memory_properties; }
static struct { VkDevice dev; VkPhysicalDevice pd; VkInstance inst; int mem_budget; uint32_t local_type; VkPhysicalDeviceMemoryProperties memp; } V = {(VkDevice)0x20, .local_type = 1,
    .memp = {.memoryTypeCount = 2, .memoryTypes = {{.heapIndex = 0}, {.heapIndex = 1}}, .memoryHeapCount = 2, .memoryHeaps = {{.size = 1 << 20}, {.size = 12ull << 30}}}};
static const struct { PFN_vkDestroyImageView vkDestroyImageView; PFN_vkDestroyImage vkDestroyImage; PFN_vkUpdateDescriptorSets vkUpdateDescriptorSets; PFN_vkGetInstanceProcAddr vkGetInstanceProcAddr; }
    vk = {destroy_view, destroy_image, update_sets, instance_function};
static void astc_log_summary_buf(const char *pfx, const char *line) {}

// What images are bound to
static uint64_t zeroed_bytes = 12345;
#define REST_MEMORY ((VkDeviceMemory)0x99)
static void vka_imem_free(vka_imem *m) { rests_freed += m->dm == REST_MEMORY; put(4); put((uintptr_t)m->dm); }
static void vks_free(vks_img *s) { put(5); put((uintptr_t)s); }
static void vks_va_give(uint64_t n) { put(6); put(n); }
static uint64_t vka_imem_zbytes(void) { return zeroed_bytes; }

// The game's pools and the objects of its textures
enum { POOLS = 3, SPACE = 1 << 20 };
static uint8_t *space;
static pool_t pools[POOLS];
static uint64_t pool_gen[POOLS] = {1, 2, 3}, pool_gens = 3;
static uint64_t nvn_pool_live(const void *pool, unsigned *flags, int *sparse) { return pool ? pool_gen[(const pool_t *)pool - pools] : 0; }
static void nvn_pool_use(int on) {}
static void dm_guest_read_mapped(void *to, uintptr_t from, size_t n) { memcpy(to, (const void *)from, n); }
static PnMemIfCensus *g_ifam;
static int ifam_on(void) { return 1; }
static int ifam_shape(const tex_t *t) { return t->d.width > 200; }
static void vka_tail_settle(pthread_mutex_t *held) {}
static VkDescriptorSet vka_bindless_set(void) { return (VkDescriptorSet)0x30; }
static uint32_t slots_there(int b) { return IDS; }
#define pn_vkb_pool_slots slots_there
enum { QT_SLOT };
static void vka_qtrace(int kind, uint64_t q, uint64_t fence, uint64_t x, uint32_t a, uint32_t b, uint32_t c, uint32_t d, const volatile void *w) {}
static pthread_mutex_t g_tmu = PTHREAD_MUTEX_INITIALIZER;
static _Thread_local int g_first_sampled, t_no_wr_stamp;
typedef struct { int unused; } vka_draw_source;
#ifndef NEW   // the C before reads the pool's slots itself
#define pn_vkb_pool_reads_wanted(id) false
#define pn_vkb_pool_reads_slot(id, null, made) do {} while (0)
#endif
static void vka_img_written(vka_img *im) { im->gpu_owned = 1; }
static vka_img *made_for(const tex_t *t);
// The zero placeholders for shapes a draw may leave unbound: views that stay, once they are made
VkImageView vka_placeholder_made(uint8_t dim) {
    static VkImageView made[256];
    if (dim && !made[dim] && submissions > 100) create_view(NULL, NULL, NULL, &made[dim]);
    return made[dim];
}
#define vka_tex_get(t, cb) made_for(t)
#define vka_tex_get_no_astc(t, cb) made_for(t)
enum { ST_ZERO = PnTexContent_Zero, ST_FILL = PnTexContent_Fill, ST_TRACK = PnTexContent_Track, ST_SPARSE = PnTexContent_Sparse };
static void rewrite_pool_slots_now(vka_img *im);
#define img_own(im, cb) 0
#define img_storage_upgrade(im, cb, need) 0
#define img_view_learn(e, im) VK_FORMAT_UNDEFINED
static VkImageView view_of_image(vka_img *im, uint64_t serial, int id_img);
#define view_of(e, im, vt, storage, ovr, strict, actual, source) view_of_image(im, (e)->t.serial, (e)->img)
#define rb_created_locked(im)
static vka_img *live_first(const uint8_t *mem, int *k), *live_next(const vka_img *im, const uint8_t *mem, int *k);

// ---- INPUTS
#ifdef NEW
#define g_img_bytes g_tc.bytes
#define g_retiring_bytes g_tc.retiring
#define g_recorded_fence g_tc.recorded
#define g_soft_n g_tc.soft_n
#define g_soft_bytes g_tc.soft_bytes
#define g_nlinger g_tc.n_lingering
#define g_big g_tc.large
#define g_nbig g_tc.n_large
#define g_lrz_prev g_tc.last_depth
#define g_bc_sync g_tc.copies
#define g_nbc_sync g_tc.n_copies
#define g_redo g_tc.redo
#define g_nredo g_tc.n_redo
#define g_rl g_tc.relist
#define g_rl_npend g_tc.relist_pending
#define g_tgen g_tc.views
#define g_live_gen g_tc.live_gen
#define g_cpuw g_tc.early
#define g_tfgw g_tc.followed
#define unref_locked pn_vkb_tex_unref
#define im_unhold_locked pn_vkb_tex_unhold
#define img_evict_locked pn_vkb_tex_evict
#define linger_take pn_vkb_tex_linger_take
#define linger_prune_locked pn_vkb_tex_linger_prune
#define cancel_region_writes(im) do {} while (0)   // (none wait here: tests/c_writes)
#define redo_add_locked pn_vkb_tex_read_again
static void wb_queue_locked(vka_img *im) {   // (a GPU write queues it: tests/c_writes)
    if (!im->wb_pending && pn_tex_wb_queue_push(g_tc.write_backs, (uint64_t)(uintptr_t)im)) im->wb_pending = 1, im->refs++;
}
#define wb_get() g_tc.write_backs
#define prune_now(urgent) pn_vkb_tex_prune(urgent)
static int mem_lifetime(void) { return profile.mem_lifetime; }
static void log_said(const char *line) { log_line("%s", line); }
static uint32_t memory_type(uint32_t types, uint32_t want, uint32_t avoid) { return 0; }
static int bind_own(uint64_t image, uint32_t kind, const void *needs, vka_imem *m) { m->dm = REST_MEMORY; rests_bound++; return 0; }
static void unused(void) { abort(); }
static void tex_lock(int lock) { if (lock) pthread_mutex_lock(&g_tmu); else pthread_mutex_unlock(&g_tmu); }
static void setup(void) {
    PnVkbTexHost host;
    PnVkbTexDevice dev = {.device = V.dev, .live = &live, .memory_budget = V.mem_budget != 0};
    for (void (**f)(void) = (void *)&host; f < (void (**)(void))(&host + 1); f++) *f = unused;
    for (PnVkbFn *f = (void *)&dev.fns; f < (PnVkbFn *)(&dev.fns + 1); f++) *f = unused;
    host.write_back.lock = tex_lock;
    host.log = host.red = log_said, host.frame = vka_frame, host.after = (void *)vka_after, host.retire_fence = vka_retire_fence, host.memory_type = memory_type;
    host.images.fence_last = vka_fence_last, host.images.sparse_give = vks_va_give, host.images.bind_own = bind_own, host.images.pool_live = nvn_pool_live;
    host.lifetime = (PnVkbLifetimeHost){vka_done, vka_imem_free, vks_free, mem_lifetime, tex_obj_holds};
    host.limit = (PnVkbLimitHost){now_ns, memory_sample, limit_heap, trim_advice, vka_hal_tex_cache_cap_bytes, vka_hal_tex_cache_budget_mb, vka_hal_mem_avail_mb, vka_imem_zbytes, vka_fileback_bytes,
                                  dm_movie_playing, (int (*)(enum PnEpochGateId))tex_epoch_default};
    dev.fns.destroy_image_view = (PnVkbFn)destroy_view, dev.fns.destroy_image = (PnVkbFn)destroy_image, dev.fns.create_image = (PnVkbFn)create_image, dev.fns.create_image_view = (PnVkbFn)create_view;
    dev.fns.image_requirements = (PnVkbFn)image_requirements, dev.fns.cmd_pipeline_barrier = (PnVkbFn)barrier, dev.fns.cmd_clear_color_image = (PnVkbFn)clear;
    dev.fns.image_format_properties = (PnVkbFn)format_properties;
    if (!pn_vkb_tex_init(&host, &dev)) abort();
}
#else
#define cancel_region_writes(im) rw_cancel_locked(im, 1)
#define prune_now(urgent) do { if (frame) now_ns(); /* (today each prune reads the clock) */ g_prune_urgent = (urgent); vka_tex_prune_locked(); } while (0)
static void setup(void) {}
#endif
static int skips(void) { return 1; }
static void kind_of_slot(int storage, int id, uint8_t **had) {
    const treg_ent *e = treg_lookup(id);
    *had = &has_zeros[storage][e->t.d.target & 15][e->t.d.format & 63][e->t.d.depth >= 6];   // (a cube with all its faces)
}
static void prune(bool urgent) {
    for (int k = 0; k < g_nbc_sync; k++) if (g_bc_sync[k].im) g_bc_sync[k].im->last_frame = frame;   // (the C before freed one whose copy into its alias waited, and then read it)
    prune_now(urgent);
}

enum { TEXTURES = 120, HOLDERS = 12 };
static tex_t textures[TEXTURES], copies[TEXTURES];
static uint64_t serials, image_handles = 0x100;
static vka_img *holders[HOLDERS];
static uint32_t kinds[16];
static vka_img *new_image(const tex_t *t) {
    vka_img *im = calloc(1, sizeof *im);
    im->serial = t->serial, im->mem = t->mem, im->d = t->d, im->L = t->L, im->refs = 1, im->pool = t->pool, im->pgen = nvn_pool_live(t->pool, NULL, NULL);
    im->img = (VkImage)(uintptr_t)++image_handles, im->m = (vka_imem){.dm = (VkDeviceMemory)(uintptr_t)++image_handles, .size = 1 + below(below(4) ? 1 << 20 : 1 << 28)};
    im->bytes = below(8) ? im->m.size : 0, im->last_frame = frame, im->last_fence = last, im->mode = below(3), im->gpu_owned = below(2);
    if (below(6) == 0) im->rs = (vks_img *)(uintptr_t)++image_handles, im->va = 1 + below(999);
    if (below(3) == 0) im->snap = malloc(8);
    if (below(3) == 0) im->sb_ph = malloc(8);
    return im;
}
// A texture's image, as vka_tex_get finds or makes it
static vka_img *made_for(const tex_t *t) {
    pthread_mutex_lock(&g_tmu);
    smap_ent *e = map_get(t->serial);
    vka_img *im = e ? e->im : NULL;
    if (!e) {
        int k;
        for (vka_img *o = t->mem ? live_first(t->mem, &k) : NULL; o && !im; o = live_next(o, t->mem, &k)) if (o->mem == t->mem && o->d.width == t->d.width) { im = o; if (o->linger) linger_take(o); else o->refs++; }
        for (int i = 0; i < g_nlive && !im && t->mem && below(3) == 0; i++) {   // the levels of another one's image
            vka_img *p = g_live[i];
            if (p->par || p->mem == t->mem || p->pool != t->pool || p->soft) continue;
            im = calloc(1, sizeof *im);
            im->serial = t->serial, im->mem = t->mem, im->d = t->d, im->pool = p->pool, im->img = p->img, im->refs = 1, im->par = p, im->gpu_owned = p->gpu_owned;
            p->refs++, p->nkids++;
            kinds[0]++;
        }
        if (!im) {
            linger_prune_locked();
            prune(false);
            im = new_image(t);
            if (im->mem && (im->track = below(2))) nvn_dirty_protect(im->mem, im->L.size);
            if (below(5) == 0) im->soft = 1, im->soft_saved = 100 + below(100), g_soft_n++, g_soft_bytes += im->soft_saved;
            if (g_nbig < 64 && below(3) == 0) g_big[g_nbig++] = im;
            g_img_bytes += im->bytes;
            if (im->mem && im->gpu_owned && (g_tfgw || (g_tfgw = pn_tex_gwr_new()))) im->tf_in = pn_tex_gwr_add(g_tfgw, (uintptr_t)im->mem, (uintptr_t)im->mem + im->L.size, im);
            live_add(im);
        }
        map_put(t->serial, im);
    }
    im->last_frame = frame, im->last_fence = last;
    pthread_mutex_unlock(&g_tmu);
    return im;
}
static void texture_ends(int i) {
    if (textures[i].serial) { gpb_tex_release(&textures[i]); textures[i].magic = 0, textures[i].serial = 0; }
}
// The view a registration stands for; the game's thread may end its texture meanwhile, for the cache's lock is not held
static VkImageView view_of_image(vka_img *im, uint64_t serial, int storage) {
    if (slots_only && below(40) == 0) for (int i = 0; i < TEXTURES; i++) if (textures[i].serial == serial) { texture_ends(i); kinds[1]++; }
    pthread_mutex_lock(&g_tmu);
    view_ent *v = im->views;
    while (v && v->na != (uint32_t)storage + 1) v = v->next;
    if (!v) {
        v = calloc(1, sizeof *v);
        *v = (view_ent){.next = im->views, .na = (uint32_t)storage + 1};
        create_view(NULL, NULL, NULL, &v->v);
        if (im->refs <= 0) goes_with[(uintptr_t)v->v] = 1;
        im->views = v;
        MEM_SH(pn_mem_sh_view((uintptr_t)v->v, (uintptr_t)im));
    }
    pthread_mutex_unlock(&g_tmu);
    return v->v;
}
static vka_img *any_image(void) { return g_nlive ? g_live[below((uint32_t)g_nlive)] : NULL; }
static void protections(void) {   // which pages the game may write without a fault
    FILE *f = fopen("/proc/self/maps", "r");
    uintptr_t a, b, at = (uintptr_t)space;
    char mode[8], line[512];
    while (fgets(line, sizeof line, f)) if (sscanf(line, "%lx-%lx %7s", &a, &b, mode) == 3 && a >= at && b <= at + SPACE) { put(a - at); put(b - at); put(mode[1]); }
    fclose(f);
}
static void step(int i) {
    int t = (int)below(TEXTURES), what = (int)below(100);
    vka_img *im = any_image();
    tex_t *x = &textures[t];
    if (what < 16) {
        if (x->serial) texture_ends(t);
        static const int targets[] = {1, 1, 1, 1, 4, 2, 5, 6, 8};
        *x = (tex_t){.magic = MAGIC('T', 'E', 'X', 0), .serial = ++serials, .pool = below(8) ? &pools[below(POOLS)] : NULL};
        uint32_t place = below(24);
        x->mem = below(12) ? space + place * 32768 + (below(4) == 0) * 512 : NULL;
        x->d = (nvn_texdesc){.target = targets[below(9)], .format = below(3) ? 0x25 : 0x27, .width = 100 * (1 + below(3)), .height = 64, .depth = 1 + below(7), .levels = 1};
        x->L.size = below(3) ? 40000 : 3000;
        gpb_tex_init(x);
    } else if (what < 36) {
        if (x->serial) made_for(x);
    } else if (what < 44) {
        if (below(400) == 0) for (int k = 0; k < TEXTURES; k++) texture_ends(k);   // more linger than there is room for
        if (x->serial && below(5) == 0) copies[t] = *x, gpb_tex_release(&copies[t]);   // the original lives on
        else texture_ends(t);
    } else if (what < 52) {
        int h = (int)below(HOLDERS);
        if (holders[h]) vka_tex_drop(holders[h]), holders[h] = NULL;
        else if (x->serial) holders[h] = below(2) ? vka_tex_acquire(x->serial) : vka_tex_ref(im);
    } else if (what < 60) {   // another VkImage for it
        if (im && !im->par && !im->nkids) {
            pthread_mutex_lock(&g_tmu);
            tex_t like = {.serial = im->serial, .mem = (uint8_t *)im->mem, .d = im->d, .L = im->L, .pool = (void *)im->pool};
            vka_img *n = new_image(&like);
            free(n->snap), free(n->sb_ph), n->snap = NULL, n->sb_ph = NULL;
            g_img_bytes += n->bytes;
            put(img_take(im, n) && slots_only);
            kinds[2]++, kinds[3] += im->zold != NULL;
            pthread_mutex_unlock(&g_tmu);
            if (slots_only && below(2)) rewrite_pool_slots_now(im);
        }
    } else if (what < 66) {
        if (im && !im->holds && !im->rw_pend && !im->nkids) {
            pthread_mutex_lock(&g_tmu);
            for (int k = 0; k < g_nbc_sync; k++) if (g_bc_sync[k].im == im) im = NULL;   // (the C before left the entry: it is never evicted while one waits)
            if (im) img_evict_locked(im), kinds[4]++;
            pthread_mutex_unlock(&g_tmu);
        }
    } else if (what < 67) {
        if (below(4)) return;
        uint32_t p = below(POOLS);
        pool_gen[p] = 0;
        vka_tex_drop_pool(&pools[p]);
        pool_gen[p] = ++pool_gens;
        kinds[5]++;
    } else if (what < 73) {   // what waits for an image
        pthread_mutex_lock(&g_tmu);
        uint32_t which = below(6);
        if (im && which == 0) wb_queue_locked(im);
        if (im && which == 1) redo_add_locked(im);
        if (im && which == 2 && g_nbc_sync < 60) im->refs++, g_bc_sync[g_nbc_sync++] = (bc_ent){.im = im, .full = 1};
        if (im && which == 3) { if (pn_tex_relist_note(&g_rl, im, im->serial, 1 + below(3), frame)) atomic_store(&g_rl_npend, g_rl.npend); }
        if (im && which == 4) g_lrz_prev = im;
        if (im && which == 5) cancel_region_writes(im);
        pthread_mutex_unlock(&g_tmu);
    } else if (what < 75) {   // and no longer
        pthread_mutex_lock(&g_tmu);
        int n = g_nbc_sync;
        for (int k = 0; k < n; k++) if (g_bc_sync[k].im) unref_locked(g_bc_sync[k].im);
        g_nbc_sync = 0;
        uint64_t key;
        while (pn_tex_wb_queue_drain(wb_get(), &key, 1) > 0) { vka_img *w = (vka_img *)(uintptr_t)key; w->wb_pending = 0, put(w->serial), unref_locked(w); }
        for (int k = 0; k < g_nredo; k++) if (g_redo[k]) g_redo[k]->cpu_dirty = 0, put(g_redo[k]->serial);
        g_nredo = 0;
        pthread_mutex_unlock(&g_tmu);
    } else if (what < 90) {   // the pool's registrations, and a draw that binds one
        int id = 1 + (int)below(IDS - 1);
        if (below(2) || !slots_only) treg(id, x->serial && below(9) ? x : NULL, NULL, below(4) == 0);
        else {
            treg_ent e = *treg_lookup(id);
            if (e.t.serial && !treg_dead(id, &e)) {
                vka_img *b = made_for(&e.t);
                pthread_mutex_lock(&g_tmu); b->holds++; pthread_mutex_unlock(&g_tmu);
                VkImageView v = view_of_image(b, e.t.serial, e.img);
                pthread_mutex_lock(&g_tmu);
#ifdef NEW
                int written = slot_put_locked(e.img ? 2 : 0, id, v, b, 1, vka_retire_fence());
#else
                int written = slot_put_locked(e.img ? 2 : 0, id, v, b->serial, 1);
#endif
                im_unhold_locked(b);
                pthread_mutex_unlock(&g_tmu);
                VkDescriptorImageInfo at = {VK_NULL_HANDLE, v, VK_IMAGE_LAYOUT_GENERAL};
                VkWriteDescriptorSet w = {.dstBinding = e.img ? 2 : 0, .dstArrayElement = (uint32_t)id, .descriptorCount = 1, .pImageInfo = &at};
                if (written) pool_write(1, &w, NULL);
            }
        }
    } else if (what < 92) {   // the limit, and what is said of it
        static const uint32_t resets[] = {0, 0, 0, 1, 700};
        uint32_t which = below(12);
        // (pressure and advice take the limit down in steps now, when more goes than one of them: with the slots only)
        if (which < 3) memory_now.available = (uint64_t)(slots_only ? below(which ? 6000 : 1200) : 1536 + below(6000)) << 20;
        if (which == 3) memory_now.some = below(400) / 10.0 - 1, memory_now.full = memory_now.some / 3;
        if (which == 4) trim_now = below(3) || !slots_only ? 0 : (uint8_t)below(3);
        if (which == 5) heap_budget = (uint64_t)(400 + below(6000)) << 20, zeroed_bytes = below(1 << 28), movie = below(4) == 0;
        if (which == 6) atomic_store(&live.prune_ms, below(3) ? 0 : 1 + below(3)), atomic_store(&live.img_limit_mb, below(6) ? 0 : 300 + below(1500));
        if (which == 7) frame += resets[below(5)];
        char line[1024];
        if (which == 8) vka_tex_cache_stats(line, sizeof line), log_line("%s", line), vka_tex_alias_stats(line, sizeof line), log_line("%s", line);
        if (which == 9) vka_tex_kind_log();
        uint64_t a, b; int n;
        if (which == 10) { put(vka_tex_mem(&n, &a)); put(n); put(a); vka_tex_join_mem(&a, &b, &n); put(a); put(b); put(n); }
        if (im && which == 11) { im->is_video = below(2), im->pool_fit = below(2), im->wr_last = frame, im->wr_run = below(5), im->from_mem = below(2); }
    } else {   // a submission ends and the next begins
        frame += below(3) ? 1 : below(40);
        if (slots_only) replayed = 0, recorded++, last = recorded + below(3) > last ? recorded + below(3) : last;
        else last++;
        atomic_store(&g_recorded_fence, slots_only ? recorded : last);
        pthread_mutex_lock(&g_tmu);
        prune(below(30) == 0);
        pthread_mutex_unlock(&g_tmu);
        if (slots_only) {
            no_image = below(3) == 0, no_view = below(3) == 0;
            submission_start((VkCommandBuffer)0x40, recorded);
            replayed = recorded;
            submissions++;
            for (int s = 0; s < 2; s++) for (int id = 0; id < IDS; id++) {
                uint8_t gone = goes_with[slot_view[s][id]];
                uint8_t *had;
                // without memory for zeros of its kind a slot stays as it is until the next submission, and no other one
                kind_of_slot(s, id, &had);
                if (gone && (no_image || no_view) && !*had) { slots_waited++; continue; }
                if (gone && !slots_wrong++) printf("step %d: slot %d of the %s images names view %u, %s\n", i, id, s ? "storage" : "sampled", slot_view[s][id], gone == 2 ? "which is destroyed" : "whose image was let go of");
            }
        }
        if (below(3)) finished((slots_only ? recorded : last) - 1 - below(3) % (slots_only ? recorded : last));
    }
}
static void state(void) {
#ifdef NEW
    const PnTexBudget *b = &g_tc.budget;
    put(b->limit); put(b->ws); put(b->state.pressed); put(b->shrink); put(b->gone_n); put(b->gone_bytes); put(b->gpu_gone_n); put(b->gpu_gone_bytes); put(b->once_n); put(b->once_bytes);
#else
    put(g_img_lim); put(g_img_ws); put(g_psi.pressed); put(g_psi_shrink); put(g_img_evict_n); put(g_img_evict_b); put(g_gpu_ev_n); put(g_gpu_ev_b); put((uint64_t)g_gpu_once_n); put(g_gpu_once_b);
#endif
    put(g_img_bytes); put(atomic_load(&g_retiring_bytes)); put(g_soft_n); put(g_soft_bytes); put(g_nlive); put(g_nlinger); put(g_nbig); put(g_nredo); put(atomic_load(&g_nbc_sync));
    put(atomic_load(&g_rl_npend)); put(g_live_gen); put(atomic_load(&g_tgen)); put(g_lrz_prev ? g_lrz_prev->serial : 0); put(pn_tex_gwr_len(g_tfgw)); put(pn_mem_if_census_len(g_ifam)); put((uint64_t)nwaits);
    for (int i = 0; i < g_nlive; i++) {
        const vka_img *im = g_live[i];
        put(im->serial); put(im->refs); put(im->holds); put(im->linger); put(im->last_fence); put(im->last_frame); put(im->nkids); put(im->cpu_dirty); put(im->wb_pending); put(im->retiring);
        put(im->zold != NULL); put((uintptr_t)im->img); put(im->bytes);
    }
    for (int i = 0; i < TEXTURES; i++) { smap_ent *e = textures[i].serial ? map_get(textures[i].serial) : NULL; put(e ? e->im->serial : 0); }
}
#ifdef NEW
// A GPU-written image whose texture object the game's memory no longer holds, unused for longer than the sweep of the dead images waits: it stays while a texture ID of a pool that is alive
// names a copy of the object, unless a newer image over the same storage was used or the system is short of memory
static int orphans(void) {
    enum { KEPT, NEVER_REGISTERED, CLEARED, POOL_GONE, NEWER_IMAGE, PRESSED, WARNED, LOW, CASES };
    static const char *names[CASES] = {"registered in a live pool", "never registered", "its texture ID cleared", "its pool finalized", "registered, with a newer image over its storage", "registered, the system stalls on memory",
                                       "registered, a memory warning of the system's, no stall time to be read", "registered, little memory available, no stall time to be read"};
    int wrong = 0;
    seed = 1, atomic_store(&live.img_dead, 1), atomic_store(&live.img_psi_enabled, 1);
    setup();
    for (int c = 0; c < CASES; c++) {
        tex_t *x = &textures[c];
        *x = (tex_t){.magic = MAGIC('T', 'E', 'X', 0), .serial = ++serials, .pool = &pools[0], .mem = space + c * 65536};
        x->d = (nvn_texdesc){.target = 1, .format = 0x25, .width = 100, .height = 64, .depth = 1, .levels = 1}, x->L.size = 40000;
        gpb_tex_init(x);
        vka_img *im = made_for(x);
        uint64_t serial = x->serial;
        im->gpu_owned = 1;
        if (im->par) abort();   // (a level of another image: nothing the sweep looks at)
        if (c != NEVER_REGISTERED) treg(10 + c, x, NULL, 0);
        if (c == CLEARED) treg(10 + c, NULL, NULL, 0);
        memset(x, 0, sizeof *x);   // the game reuses the object's memory, without a Finalize
        if (c == NEWER_IMAGE) {
            frame++;
            tex_t *y = &textures[CASES];
            *y = (tex_t){.magic = MAGIC('T', 'E', 'X', 0), .serial = ++serials, .pool = &pools[0], .mem = space + c * 65536};
            y->d = (nvn_texdesc){.target = 1, .format = 0x25, .width = 200, .height = 64, .depth = 1, .levels = 1}, y->L.size = 40000;
            gpb_tex_init(y);
            made_for(y);
        }
        finished(last++);
        for (int k = 0; k < 4; k++) {   // (no drop of the finalized pool: only the registration tells)
            frame += PN_TEX_TL_GPU_FRAMES;
            if (c == POOL_GONE) pool_gen[0]++;
            g_tc.budget.state.pressed = c == PRESSED;
            memory_now.some = memory_now.full = -1, memory_now.available = c == LOW ? 1ull << 30 : 4ull << 30;
            pthread_mutex_lock(&g_tmu); prune(c == WARNED && !k); pthread_mutex_unlock(&g_tmu);
            if (c == POOL_GONE) pool_gen[0]--;
        }
        int alive = 0;
        for (int i = 0; i < g_nlive; i++) alive |= g_live[i]->serial == serial;
        printf("%s: %s\n", names[c], alive ? "kept" : "evicted");
        wrong += alive != (c == KEPT);
        treg(10 + c, NULL, NULL, 0);
        pool_gen[0] = 0, vka_tex_drop_pool(&pools[0]), pool_gen[0] = ++pool_gens;   // (none of its images is left for the next case)
    }
    return wrong != 0;
}
#endif
int main(int argc, char **argv) {
    slots_only = argc > 1;
    space = mmap((void *)0x200000000000, SPACE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    static PnMemDirtySetup dirty_setup = {.skip_chunks = skips};
    pn_mem_dirty_start(&dirty_setup);
    pn_mem_dirty_add(space, SPACE);
    atomic_store(&live.mem_lifetime, -1), atomic_store(&live.img_upgrade, 1);
#ifdef NEW
    atomic_store(&live.img_cold, 1);   // (the C of BASE had no switch for the unused ones)
#endif
    float marks[] = {10, 3, 25};
    memcpy(&live.img_psi_hold_bits, &marks[0], 4), memcpy(&live.img_psi_ease_bits, &marks[1], 4), memcpy(&live.img_psi_shrink_bits, &marks[2], 4);
#ifdef NEW
    if (argc > 1 && !strcmp(argv[1], "orphans")) return orphans();
#endif
    for (int round = 0; round < 24; round++) {
        seed = 0x9e3779b97f4a7c15 * (uint64_t)(round + 1);
        linger_rule = round % 4 != 3, fresh_rule = round % 3 - 1;
        atomic_store(&live.mem_shadow, round % 5 == 4), atomic_store(&live.mem_lifetime, round % 5 == 3 ? 1 : -1);
        atomic_store(&live.img_psi_enabled, round % 6 != 5), atomic_store(&live.img_reserve_mb, round % 7 == 6 ? 900 : 0), atomic_store(&live.img_gpu_once, round % 4 - 1 & 3 ? -1 : 0);
        gates = round % 5 != 2;
        // (0 instead of unset where the game's default is off: what the sweep then does has changed, tests/image_dead.rs)
        atomic_store(&live.img_dead, gates || round % 3 ? round % 3 - 1 : 0), atomic_store(&live.eager_tex, slots_only ? 0 : round % 8 == 7), budget_mb = round % 4 < 2 ? 768 : 2048 + 64 * (uint32_t)round;
        atomic_store(&live.debug_flags, round % 2 ? TEX_DBG_BIT_MEMLOG_IMG | TEX_DBG_BIT_EAGER_TEX : 0), atomic_store(&live.memlog_img_s_bits, ((union { float f; uint32_t w; }){0.01f}).w);
        V.mem_budget = round % 3 != 0;
        setup();
        for (int i = 0; i < 6000; i++) {
            step(round * 6000 + i);
            state();
            if (i % 16 == 0) protections();
        }
        if (slots_only) table_differs += pn_mem_sh_stats(NULL);
        if (!slots_only) printf("%d: %016llx, %d images, %llu made\n", round, (unsigned long long)sum, g_nlive, (unsigned long long)image_handles);
    }
    if (!slots_only) { printf("%u level children, %u given another VkImage, %u of them held, %u evicted, %u pools finalized\n", kinds[0], kinds[2], kinds[3], kinds[4], kinds[5]); return 0; }
    printf("%u submissions, %u slots written, %u textures ended while a slot was written, %u views of zeros, %u times there was no memory for one: %u slots named a view that was gone, %llu differences in rt-memory's lifetime table\n",
           submissions, slots_written, kinds[1], zeros_made, slots_waited, slots_wrong, (unsigned long long)table_differs);
    if (rests_bound - rests_freed != zeros_made) { printf("%u images of zeros for %u views\n", rests_bound - rests_freed, zeros_made); return 1; }
    return slots_wrong != 0 || table_differs != 0;
}
