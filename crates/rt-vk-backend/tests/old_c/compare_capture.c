// SPDX-License-Identifier: GPL-3.0-only
// DM_NVN_CAPTURE before (old_capture.h as CAPTURE) and after (src/diag/capture and src/diag/host/capture.rs): tests/test_capture_old_c.py builds this file with each, runs both and
// compares every file they leave: the captures, the pictures and the log. The game is made up: pools, textures, images, programs and segments of every record from a fixed seed.
// Each configuration has a process and a folder of its own. Usage: <program> <the configurations>, in an empty folder.
#ifdef CAPTURE
#include CAPTURE
#else
#include "vka_capture.h"
#include "../../host/plat/plat.h"
#include "../../include/pn_engine_config.h"
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <zlib.h>
#endif
#include "../nvn/nvn_obj.h"
#include "../../include/pn_nvn.h"
#ifndef PROG_MAGIC
#define PROG_MAGIC PN_NVN_PROG_MAGIC
#define PROG_SNAP_MAGIC PN_NVN_PROG_COPY_MAGIC
#endif
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
static uint64_t rs;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) (rnd() % (uint64_t)(n))
static uint64_t mix(uint64_t v) { v = (v ^ v >> 31) * 0x9E3779B97F4A7C15ull; return v ^ v >> 29; }

// ---------- The game's memory: pools, what lies outside them, objects ----------
#define AT ((uint8_t *)0xA00000000)
enum { POOLS = 6 << 20, OUTSIDE = 1 << 20, OBJECTS = 1 << 20, ALL = POOLS + OUTSIDE + OBJECTS, SEG = 1 << 16, NSEG = 10, NTEX = 40, NPOOL = 8, NPROG = 8, NDPOOL = 5, NSYNC = 6, NIMG = 48, NSAMP = 20 };
typedef struct { tex_t tex[NTEX]; pool_t pool[NPOOL]; prog_snap_t prog[NPROG]; dpool_t dpool[NDPOOL]; sync_t sync[NSYNC]; } objects;
#define O ((objects *)(AT + POOLS + OUTSIDE))
static uint8_t *g_copy;   // the shadow pool's memory
static int g_shadow, g_cfg, g_stop_fails, g_wait_fails;
static struct { uint64_t lo, size; } g_pools[NPOOL + 1];
static int g_npools;
static vka_img g_im[NIMG];
static struct { int ok; tex_t t; view_t v; uint8_t has_v, img; } g_treg[NTEX];
static samp_par g_samp[NSAMP];
static uint64_t g_now = 5000;
static char g_setting[200];

// ---------- The host ----------
uint64_t g_t0_ns = 1000;
module_t *g_mod;
int g_nmod;
vka_fns vk;
vka_dev V;
uint64_t now_ns(void) { return g_now; }
const char *dm_module_dir(void) { return "pack"; }
const char *dm_main_build_id(void) { return ""; }
void *vka_fn(const char *name) { VKA_INSTANCE_FNS(VKA_NAMED) VKA_DEVICE_FNS(VKA_NAMED) return NULL; }
PnVkbReplayDevice vka_replay_device(void) { return (PnVkbReplayDevice){.device = V.dev, .queue_lock = &V.qmu, .name = V.props.deviceName, .game = DM_GAME_ID}; }
int dm_guest_stop_all(uint64_t ns) { fprintf(stderr, "stop %d\n", (int)(ns / 1000000)); return g_stop_fails; }
void dm_guest_resume_all(void) { fprintf(stderr, "resume\n"); }
int nvn_dpool_base(const void *pool, int tex) { return (int)((const dpool_t *)pool - O->dpool) * 100 + tex; }
int nvn_host_readable(uint64_t a, uint64_t n) { return a >= (uint64_t)AT && a + n <= (uint64_t)AT + ALL && (a >> 12) % 11; }
void plat_sha256(const void *p, size_t n, uint8_t md[32]) { uint64_t h = n; for (size_t i = 0; i < n; i++) h = mix(h ^ ((const uint8_t *)p)[i]); for (int i = 0; i < 4; i++) { memcpy(md + 8 * i, &h, 8); h = mix(h); } }
void plat_sha256_init(plat_sha256_t *c) { memset(c, 0, sizeof *c); }
void plat_sha256_update(plat_sha256_t *c, const void *p, size_t n) { uint64_t h; memcpy(&h, c, 8); for (size_t i = 0; i < n; i++) h = mix(h ^ ((const uint8_t *)p)[i]); memcpy(c, &h, 8); }
void plat_sha256_final(uint8_t md[32], plat_sha256_t *c) { memset(md, 0, 32); memcpy(md, c, 8); }
uLong compressBound(uLong n) { return n; }
int compress2(Bytef *d, uLongf *dn, const Bytef *s, uLong n, int level) { (void)level; memcpy(d, s, n); *dn = n; return Z_OK; }
uLong crc32(uLong c, const Bytef *p, uInt n) { for (uInt i = 0; i < n; i++) c = mix(c ^ p[i]) & 0xffffffff; return c; }

// ---------- The replay ----------
static int g_done;   // the GPU and the replay are done with what was submitted
void gpb_finish(void) { g_done = 1; }
void gpb_sub_begin(void) { g_done = 0; }
uint64_t gpb_sub_commit(void) { return 0; }
int prog_key(const prog_t *p, unsigned s, uint8_t key[8]) { uint64_t k = mix(p->serial * 8 + s); if (k % 5 == 0) return 0; memcpy(key, &k, 8); return 1; }
int vka_init(void) { return 1; }
int vka_hung(void) { return 0; }
uint64_t vka_hang_ns(void) { return 30000000000ull; }   // (what the C waited)
uint64_t vka_frame(void) { return 77; }
int vka_nvn2(void) { return 0; }
int vka_origin_ll(void) { return g_cfg & 1; }
int vka_queue_origin_ll(void) { return g_done ? g_cfg >> 1 & 1 : -1; }
int vka_present_origin_ll(void) { return g_cfg >> 2 & 1; }
int vka_depth_zero(void) { return 1; }
const char *vka_driver_tag(void) { return NULL; }
const char *vka_shader_lib_path(void) { return ""; }
const char *vka_rt_str(uint32_t id) { return id == PnConfigStrId_NvnCapture ? (g_setting[0] ? g_setting : NULL) : id == PnConfigStrId_BuildCommit ? "c0ffee" : NULL; }
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) { (void)bits; (void)want; (void)avoid; return 0; }
void vka_barrier_at(VkCommandBuffer cb, const char *file, int line) { (void)cb; (void)file; (void)line; }
void vka_tex_own(vka_img *im, VkCommandBuffer cb) { (void)im; (void)cb; }
void vka_cap_freeze_tex(int on) { fprintf(stderr, "freeze %d, done %d\n", on, g_done); }
int vka_shadow_on(void) { return g_shadow; }
void vka_shadow_cap_prepare(void) {   // the shadow copy as it is now
    for (size_t p = 0; g_shadow && p < ALL; p += 4096) if (mix(p) % 3 == 0) for (int i = 0; i < 4096; i += 64) { memcpy(g_copy + p + i, AT + p + i, 64); g_copy[p + i] ^= 0x55; }
}
const uint8_t *vka_shadow_cap_page(uintptr_t a, size_t n) {
    size_t p = a - (uintptr_t)AT;
    if (!g_shadow || p >= ALL || mix(p & ~4095ull) % 3) return NULL;
    if (n > 4096 - p % 4096) { fprintf(stderr, "%zu bytes over a page's end\n", n); abort(); }
    return g_copy + p;
}
int vka_pools(uint64_t *lo, uint64_t *size, int max) {
    for (int i = 0; i < g_npools && i < max; i++) { lo[i] = g_pools[i].lo; size[i] = g_pools[i].size; }
    return g_npools;
}
int vka_cap_treg(int i, tex_t *t, view_t *v, uint8_t *has_v, uint8_t *img, int *n, int *id) {
    if (n) *n = NTEX;
    if (id && i >= 0) *id = 256 + i;
    if (i < 0 || !g_treg[i].ok) return 0;
    *t = g_treg[i].t; *v = g_treg[i].v; *has_v = g_treg[i].has_v; *img = g_treg[i].img;
    return 1;
}
int vka_cap_sreg(int id, samp_par *p, int *n) {
    if (n) *n = NSAMP;
    if (id < 0 || g_samp[id].reduction == 9) return 0;
    *p = g_samp[id];
    return 1;
}
int vka_cap_cpuw(uint64_t serial) { return mix(serial) % 6 == 0; }
vka_img *vka_tex_acquire(uint64_t serial) {
    for (int i = 0; i < NIMG; i++) if (g_im[i].serial == serial) { g_im[i].refs++; return &g_im[i]; }
    return NULL;
}
vka_img *vka_cap_shared(const tex_t *t) { return mix(t->serial) % 3 ? NULL : vka_tex_acquire(1 + mix(t->serial) % NIMG); }
void vka_tex_drop(vka_img *im) { im->refs--; }
int vka_tex_live_refs(vka_img **out, int max) { int n = 0; for (int i = 0; i < NIMG && n < max; i++) { g_im[i].refs++; out[n++] = &g_im[i]; } return n; }
int vka_prog_shaders(const prog_t *p, vka_progsh *out) {
    static dmsh_vk_entry e;
    static vka_shader sh;
    memset(out, 0, sizeof *out);
    e.vin_mask = 5;
    sh.e = &e;
    sh.key = p->serial;
    for (int s = 0; s < 6; s++) if (mix(p->serial + (uint64_t)s) % 3) out->sh[s] = &sh;
    return p->serial % 4 != 0;
}

// ---------- Vulkan: one buffer, filled with what the copy asks for ----------
static struct { size_t n; uint8_t *p; } g_buf;
// After a wait that ran out the GPU may still use the command buffer and the buffer: the C freed the one and recorded the other again, the Rust must not
static uintptr_t g_cb, g_busy_cb;
static int g_buf_busy;
static void in_use(int busy, const char *what) {
#ifndef CAPTURE
    if (busy) { fprintf(stderr, "%s is still in use\n", what); abort(); }
#else
    (void)busy; (void)what;
#endif
}
static VkResult create_pool(VkDevice d, const VkCommandPoolCreateInfo *i, const VkAllocationCallbacks *a, VkCommandPool *o) { (void)d; (void)i; (void)a; *o = (VkCommandPool)(uintptr_t)1; return g_cfg % 23 == 5 ? VK_ERROR_DEVICE_LOST : VK_SUCCESS; }
static VkResult alloc_cb(VkDevice d, const VkCommandBufferAllocateInfo *i, VkCommandBuffer *o) { (void)d; (void)i; *o = (VkCommandBuffer)++g_cb; return VK_SUCCESS; }
static VkResult reset_cb(VkCommandBuffer c, VkCommandBufferResetFlags f) { (void)f; in_use((uintptr_t)c == g_busy_cb, "the command buffer"); return VK_SUCCESS; }
static VkResult begin_cb(VkCommandBuffer c, const VkCommandBufferBeginInfo *i) { (void)c; (void)i; return VK_SUCCESS; }
static VkResult end_cb(VkCommandBuffer c) { (void)c; return VK_SUCCESS; }
static void barrier(VkCommandBuffer c, VkPipelineStageFlags a, VkPipelineStageFlags b, VkDependencyFlags f, uint32_t n, const VkMemoryBarrier *m, uint32_t bn, const VkBufferMemoryBarrier *bm, uint32_t in, const VkImageMemoryBarrier *im) {
    (void)c; (void)a; (void)b; (void)f; (void)n; (void)m; (void)bn; (void)bm; (void)in; (void)im;
}
static VkResult create_fence(VkDevice d, const VkFenceCreateInfo *i, const VkAllocationCallbacks *a, VkFence *o) { (void)d; (void)i; (void)a; *o = (VkFence)(uintptr_t)1; return VK_SUCCESS; }
static void destroy_fence(VkDevice d, VkFence f, const VkAllocationCallbacks *a) { (void)d; (void)f; (void)a; }
static VkResult submit(VkQueue q, uint32_t n, const VkSubmitInfo *i, VkFence f) { (void)q; (void)n; (void)i; (void)f; return VK_SUCCESS; }
static VkResult wait_fences(VkDevice d, uint32_t n, const VkFence *f, VkBool32 all, uint64_t t) { (void)d; (void)n; (void)f; (void)all; (void)t; g_now += 7000000; if (g_wait_fails) { g_busy_cb = g_cb; g_buf_busy = 1; } return g_wait_fails ? VK_TIMEOUT : VK_SUCCESS; }
static VkResult create_buffer(VkDevice d, const VkBufferCreateInfo *i, const VkAllocationCallbacks *a, VkBuffer *o) { (void)d; (void)a; g_buf_busy = 0; g_buf.n = i->size; *o = (VkBuffer)(uintptr_t)1; return VK_SUCCESS; }
static void requirements(VkDevice d, VkBuffer b, VkMemoryRequirements *r) { (void)d; (void)b; *r = (VkMemoryRequirements){g_buf.n, 16, 1}; }
static VkResult alloc_memory(VkDevice d, const VkMemoryAllocateInfo *i, const VkAllocationCallbacks *a, VkDeviceMemory *o) { (void)d; (void)a; *o = VK_NULL_HANDLE; if (mix(i->allocationSize) % 61 == 0) return VK_ERROR_OUT_OF_DEVICE_MEMORY; g_buf.p = calloc(1, g_buf.n); *o = (VkDeviceMemory)(uintptr_t)1; return VK_SUCCESS; }
static VkResult bind_buffer(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize o) { (void)d; (void)b; (void)m; (void)o; return VK_SUCCESS; }
static VkResult map_memory(VkDevice d, VkDeviceMemory m, VkDeviceSize o, VkDeviceSize n, VkMemoryMapFlags f, void **p) { (void)d; (void)m; (void)o; (void)n; (void)f; *p = g_buf.p; return VK_SUCCESS; }
static void destroy_buffer(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { (void)d; (void)b; (void)a; in_use(g_buf_busy, "the buffer"); }
static void free_memory(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *a) { (void)d; (void)m; (void)a; in_use(g_buf_busy, "the memory"); free(g_buf.p); }
static void image_to_buffer(VkCommandBuffer c, VkImage img, VkImageLayout l, VkBuffer b, uint32_t n, const VkBufferImageCopy *r) {
    (void)c; (void)l; (void)b;
    const vka_img *im = &g_im[(uintptr_t)img - 1];
    uint64_t h = 0;
    for (uint32_t i = 0; i < n; i++) {
        size_t end = i + 1 < n ? r[i + 1].bufferOffset : g_buf.n;
        uint64_t v = mix(im->serial << 16 ^ (uint64_t)im->cap_gen << 40 ^ r[i].imageSubresource.mipLevel ^ r[i].imageSubresource.baseArrayLayer << 4 ^ r[i].imageSubresource.aspectMask << 8);
        for (size_t at = r[i].bufferOffset; at < end; at++) g_buf.p[at] = (uint8_t)(v = v * 6364136223846793005ull + 1442695040888963407ull, v >> 56);
        h = mix(h ^ r[i].bufferOffset ^ (uint64_t)r[i].imageExtent.width << 20 ^ (uint64_t)r[i].imageExtent.height << 40 ^ r[i].imageExtent.depth);
    }
    fprintf(stderr, "read image %d: %u copies, %zu bytes, %llx\n", (int)(uintptr_t)img, n, g_buf.n, (unsigned long long)h);
}

// ---------- The made-up game ----------
static uint8_t *address(void) {
    uint64_t k = R(40);
    if (k == 0) return NULL;
    if (k == 1) return (uint8_t *)(uintptr_t)(0x1000 + R(1 << 20));   // nothing there
    if (k < 6) return AT + POOLS + R(OUTSIDE / 64) * 64;
    uint64_t p = R(g_npools);
    return (uint8_t *)(uintptr_t)(g_pools[p].lo + R(g_pools[p].size ? g_pools[p].size : 1));
}
static void texture(tex_t *t) {
    *t = (tex_t){.magic = R(30) ? MAGIC('T', 'E', 'X', 0) : 0, .mem = address(), .pool = R(5) ? &O->pool[R(NPOOL)] : NULL, .serial = R(20) ? 1 + R(NIMG + 20) : 0};
    t->d.width = (uint32_t)R(100);
    t->L.size = R(9) ? R(20000) : R(1 << 22);
    t->off = (int64_t)R(1000);
}
static void image(int i) {
    static const struct { int vk; uint8_t kind, bpb, bw, bh; } f[] = {
        {VK_FORMAT_R8G8B8A8_UNORM, 0, 4, 1, 1}, {VK_FORMAT_B8G8R8A8_SRGB, 0, 4, 1, 1}, {VK_FORMAT_A2B10G10R10_UNORM_PACK32, 0, 4, 1, 1}, {VK_FORMAT_B10G11R11_UFLOAT_PACK32, 0, 4, 1, 1},
        {VK_FORMAT_E5B9G9R9_UFLOAT_PACK32, 0, 4, 1, 1}, {VK_FORMAT_R16G16B16A16_SFLOAT, 0, 8, 1, 1}, {VK_FORMAT_R16G16_SFLOAT, 0, 4, 1, 1}, {VK_FORMAT_R16_SFLOAT, 0, 2, 1, 1},
        {VK_FORMAT_R32_SFLOAT, 0, 4, 1, 1}, {VK_FORMAT_R16_UNORM, 0, 2, 1, 1}, {VK_FORMAT_R8_UNORM, 0, 1, 0, 0}, {VK_FORMAT_R8G8_UNORM, 0, 2, 1, 1}, {VK_FORMAT_R8G8B8A8_UINT, 1, 4, 1, 1},
        {VK_FORMAT_D16_UNORM, 3, 2, 1, 1}, {VK_FORMAT_D32_SFLOAT, 3, 4, 1, 1}, {VK_FORMAT_X8_D24_UNORM_PACK32, 3, 4, 1, 1}, {VK_FORMAT_S8_UINT, 4, 1, 1, 1}, {VK_FORMAT_D24_UNORM_S8_UINT, 5, 4, 1, 1},
        {VK_FORMAT_D32_SFLOAT_S8_UINT, 5, 8, 1, 1}, {VK_FORMAT_BC1_RGBA_UNORM_BLOCK, 0, 8, 4, 4}, {VK_FORMAT_ASTC_8x5_UNORM_BLOCK, 0, 16, 8, 5}, {VK_FORMAT_R32G32B32A32_UINT, 1, 16, 1, 1}, {VK_FORMAT_UNDEFINED, 0, 0, 1, 1}};
    size_t k = R(sizeof f / sizeof *f);
    vka_img *im = &g_im[i];
    *im = (vka_img){.serial = 1 + (uint64_t)i, .mem = address(), .pool = &O->pool[R(NPOOL)], .w = 1 + (uint32_t)R(40), .h = 1 + (uint32_t)R(40), .depth = 1 + (uint32_t)R(6), .layers = (uint32_t)R(4), .levels = (uint32_t)R(7), .samples = 1};
    im->img = R(30) ? (VkImage)(uintptr_t)(i + 1) : VK_NULL_HANDLE;
    im->d.target = R(5) ? NVN_TEXTURE_TARGET_2D : NVN_TEXTURE_TARGET_3D;
    im->d.samples = R(25) ? 0 : 4;
    if (!R(25)) im->samples = 2;
    im->L.size = R(5000);
    im->f = (PnFormatPlan){.vk = f[k].vk, .view = f[k].vk, .kind = f[k].kind, .bpb = f[k].bpb, .bw = f[k].bw, .bh = f[k].bh};
}
static void image_state(vka_img *im) {
    im->inited = R(12) != 0;
    im->track = !R(3);
    im->gpu_owned = !R(3);
    im->is_video = !R(12);
    im->cap_gen += !R(3);
}
static void registered(int i) {
    g_treg[i].ok = R(4) != 0;
    texture(&g_treg[i].t);
    g_treg[i].t.magic = MAGIC('T', 'E', 'X', 0);
    g_treg[i].has_v = !R(3);
    g_treg[i].v = (view_t){.set_levels = 1, .nlevels = (uint8_t)R(9), .format = (uint16_t)R(200)};
    g_treg[i].img = !R(5);
}
static void sampler(int i) { g_samp[i] = (samp_par){.minf = (uint8_t)R(5), .reduction = R(6) ? 0 : 9, .lod_max = (float)R(16), .border = {0, 0, 0, (float)R(2)}}; }
static void add_pool(void) {
    uint64_t lo = (uint64_t)AT + (R(3) ? R(POOLS / 4096 - 80) * 4096 : R(POOLS - (80 << 12)));
    for (int i = 0; i < g_npools; i++) lo += lo == g_pools[i].lo;   // (qsort leaves two at one address in any order)
    g_pools[g_npools].lo = lo;
    g_pools[g_npools++].size = R(12) ? 1 + R(80 << 12) : 0;
}
static uint8_t *segment(int i) { return AT + (i < NSEG - 2 ? 0 : POOLS + OUTSIDE - (2 << 20) / 8) + (size_t)i % (NSEG - 2) * SEG; }

// Fills the fields the walk visits, until it visits no other: a count or a length that is a field too may change where it goes
typedef struct { uint64_t *at[80], v[80]; int n, changed, inside; uint8_t *payload; uint32_t len; } fill;
static int filled(fill *f, uint64_t *at) {
    uint64_t v;
    memcpy(&v, at, 8);
    for (int i = 0; i < f->n; i++) if (f->at[i] == at && f->v[i] == v) return 1;
    return 0;
}
static int set(fill *f, uint64_t *at, uint64_t v) {
    if (f->n == 80) { fprintf(stderr, "too many fields\n"); abort(); }
    memcpy(at, &v, 8);
    f->at[f->n] = at;
    f->v[f->n++] = v;
    return f->changed = 1;
}
static int fill_addr(void *ctx, uint64_t *at, uint64_t len, int w) { (void)len; (void)w; return filled(ctx, at) || set(ctx, at, (uint64_t)address()); }
static int fill_obj(void *ctx, int kind, uint64_t *at, uint8_t *payload, uint32_t size) {
    fill *f = ctx;
    (void)payload; (void)size;
    if (filled(f, at)) return 1;
    if (kind == CAP_K_SEG) return set(f, at, (uint64_t)segment((int)R(NSEG)));
    if (!R(12)) return set(f, at, 0);
    if (kind == CAP_K_TEX && f->inside && R(2)) {   // (a snapshot has one pointer to it)
        f->inside = 0;
        return set(f, at, (uint64_t)(f->payload + f->len - sizeof(tex_t)));
    }
    return set(f, at, kind == CAP_K_TEX ? (uint64_t)&O->tex[R(NTEX)] : kind == CAP_K_PROG ? (uint64_t)&O->prog[R(NPROG)] : kind == CAP_K_DPOOL ? (uint64_t)&O->dpool[R(NDPOOL)] : kind == CAP_K_SYNC ? (uint64_t)&O->sync[R(NSYNC)] : (uint64_t)&O->pool[R(NPOOL)]);
}
static uint32_t record(uint8_t *p, uint32_t op) {
    static const cap_ops ops = {fill_addr, fill_obj};
    op_hdr h = {.op = op, .size = 8 + 8 * (uint32_t)(R(15) ? 40 + R(30) : R(12))};
    memcpy(p, &h, 8);
    fill f = {.payload = p + 8, .len = h.size - 8};
    for (uint32_t i = 0; i < f.len; i += 8) {
        uint64_t v = R(3) ? R(9) | (R(3) ? 0 : R(20) << 32) : R(5) ? R(3000) : R(3 << 20);
        memcpy(f.payload + i, &v, 8);
    }
    f.inside = f.len >= 60 * 8 && op != OP_DLSS && !R(2);
    if (f.inside) { tex_t t; texture(&t); memcpy(f.payload + f.len - sizeof t, &t, sizeof t); }
    do {
        f.changed = 0;
        cap_rec_fields(op, f.payload, h.size, &ops, &f);
    } while (f.changed);
    return h.size;
}
static void build_segment(int s) {
    uint8_t *p = segment(s);
    int n = (int)R(30);
    for (int i = 0; i < n; i++) {
        uint32_t op = 1 + (uint32_t)R(OP_COUNT_ - 1);
        p += record(p, op == OP_JUMP ? OP_CALL : op);
    }
    if (!R(60)) { op_hdr bad = {.op = R(2) ? 1000 : OP_DRAW, .size = R(2) ? 12 : 0}; memcpy(p, &bad, 8); }
    else if (!R(4)) record(p, OP_JUMP);
    else { op_hdr end = {.op = OP_END, .size = 8}; memcpy(p, &end, 8); }
}
static void bytes(int n) { while (n--) { uint8_t *p = AT + R(POOLS + OUTSIDE - 5000); size_t l = 1 + R(R(5) ? 40 : 5000); while (l--) *p++ += 3; } }
static void change(void) {
    bytes((int)R(12));
    for (int i = 0; i < NIMG; i++) if (!R(5)) image_state(&g_im[i]);
    for (int i = 0; i < 3; i++) { registered((int)R(NTEX)); sampler((int)R(NSAMP)); texture(&O->tex[R(NTEX)]); }
    if (g_npools < NPOOL && !R(4)) add_pool();
    if (!R(30)) g_pools[R(g_npools)].size += 4096 * R(20);
    for (int i = 0; i < NSEG; i++) build_segment(i);
}
static void world(void) {
    if (mmap(AT, ALL, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_FIXED, -1, 0) != AT) { perror("mmap"); exit(2); }
    g_copy = calloc(1, ALL);
    for (size_t i = 0; i < POOLS + OUTSIDE; i += 256) *(uint64_t *)(AT + i) = rnd();
    g_shadow = !R(3);
    g_pools[0].lo = (uint64_t)AT;
    g_pools[0].size = (NSEG - 2) * SEG;
    g_npools = 1;
    while (g_npools < 6) add_pool();
    for (int i = 0; i < NPOOL; i++) O->pool[i] = (pool_t){.magic = 1, .flags = (uint32_t)R(100), .mem = address(), .size = R(1 << 20), .vmode = R(60) ? (int32_t)R(2) : 2};
    for (int i = 0; i < NPROG; i++) O->prog[i].p = (prog_t){.magic = R(2) ? PROG_MAGIC : PROG_SNAP_MAGIC, .nstage = (uint32_t)R(7), .serial = 1 + R(5)};
    for (int i = 0; i < NDPOOL; i++) O->dpool[i] = (dpool_t){.pool = R(5) ? &O->pool[R(NPOOL)] : NULL, .off = (int64_t)R(5000), .n = (int32_t)R(500)};
    for (int i = 0; i < NTEX; i++) { texture(&O->tex[i]); registered(i); }
    for (int i = 0; i < NSAMP; i++) sampler(i);
    for (int i = 0; i < NIMG; i++) { image(i); image_state(&g_im[i]); }
}
static void setting(void) {
    static const char *const wrong[] = {"", "x", "0:1:a", "3:1:", "3:a:b", "3", "@:1:a", "@0:1:a", "@-2:1:a", "@2:1:", "@2:x:a", "@x:1:a", "-1:1:a", "3 :1:a", "@2 :1:a"};
    const char *path = g_cfg % 31 == 7 ? "log/x/cap" : g_cfg % 7 ? "a/b/cap" : "cap";
    int frame = 1 + (int)R(3), frames = R(9) ? 1 : 3;
    if (g_cfg < (int)(sizeof wrong / sizeof *wrong)) strlcpy(g_setting, wrong[g_cfg], sizeof g_setting);
    else if (R(3)) snprintf(g_setting, sizeof g_setting, "%s%d:%d:%s", R(5) ? "" : " +", frame, frames, path);
    else snprintf(g_setting, sizeof g_setting, "@%s:%d:%s", (const char *[]){"0.02", "1e-2", " .03", "+0.005"}[R(4)], frames, path);
}
static void run(void) {
    rs = 88172645463325252ull + (uint64_t)g_cfg * 0x9E3779B97F4A7C15ull;
    for (int i = 0; i < 8; i++) rnd();
    setting();
    world();
    g_stop_fails = !R(6);
    g_wait_fails = !R(20);
    vk = (vka_fns){.vkCreateCommandPool = create_pool, .vkAllocateCommandBuffers = alloc_cb, .vkResetCommandBuffer = reset_cb, .vkBeginCommandBuffer = begin_cb, .vkEndCommandBuffer = end_cb, .vkCmdPipelineBarrier = barrier,
        .vkCreateFence = create_fence, .vkDestroyFence = destroy_fence, .vkQueueSubmit = submit, .vkWaitForFences = wait_fences, .vkCreateBuffer = create_buffer, .vkGetBufferMemoryRequirements = requirements,
        .vkAllocateMemory = alloc_memory, .vkBindBufferMemory = bind_buffer, .vkMapMemory = map_memory, .vkDestroyBuffer = destroy_buffer, .vkFreeMemory = free_memory, .vkCmdCopyImageToBuffer = image_to_buffer};
    pthread_mutex_init(&V.qmu, NULL);
    for (int frame = 0; frame < 7; frame++) {
        for (int n = R(12) ? 1 + (int)R(3) : 0; n; n--) {
            uint64_t handles[4];
            int nh = (int)R(5);
            change();
            for (int i = 0; i < nh; i++) handles[i] = (uint64_t)segment((int)R(NSEG));
            g_done = 0;
            nvn_cap_submit(nh, handles);
            g_done = 0;
            bytes((int)R(4));
            nvn_cap_submit_end();
            g_now += 1000000;
        }
        static const int crop[4] = {1, 2, 30, 40};
        nvn_cap_present(R(12) ? &O->tex[R(NTEX)] : NULL, R(2) ? crop : NULL);
        g_now += 9000000;
    }
    int refs = 0;
    for (int i = 0; i < NIMG; i++) refs += g_im[i].refs;
    fprintf(stderr, "%d images still held\n", refs);
}
int main(int argc, char **argv) {
    int n = argc > 1 ? atoi(argv[1]) : 0, bad = 0, status;
    for (g_cfg = 0; g_cfg < n; g_cfg++) {
        fflush(NULL);
        pid_t child = fork();
        if (!child) {
            char dir[16];
            snprintf(dir, sizeof dir, "%d", g_cfg);
            if (mkdir(dir, 0777) || chdir(dir) || !freopen("log", "w", stderr)) _exit(2);
            setvbuf(stderr, NULL, _IONBF, 0);   // in one order with the lines Rust writes
            run();
            fflush(NULL);
            _exit(0);
        }
        if (waitpid(child, &status, 0) != child || status) { printf("configuration %d: status %#x\n", g_cfg, status); bad = 1; }
    }
    return bad;
}
