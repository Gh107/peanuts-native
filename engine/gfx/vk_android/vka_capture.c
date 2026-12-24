// DM_NVN_CAPTURE on Android, the C side of crates/rt-vk-backend src/diag/capture: which frame is captured, what goes into the file and in which order are its rules. Here are
// the GPU work (waiting for it, reading an image back), the file, the picture's PNG, and what the capture asks the replay's tables for (g_cap_host). The replayer (vka_replay.c,
// nxhost_replay) uses the image copies, the digest and the interface hash too.
#include "vka_capture.h"
#include "../../host/plat/plat.h"
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <zlib.h>

#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#endif

#ifndef MIN
#define MIN(a, b) ((a) < (b) ? (a) : (b))
#endif
#define CLOG(...) LOG("DM_NVN_CAPTURE: " __VA_ARGS__)
#define CRED(...) LOG("[RED] DM_NVN_CAPTURE: " __VA_ARGS__)

// ---------- One-off GPU work ----------
static VkCommandPool g_ocp; static VkCommandBuffer g_ocb; static pthread_mutex_t g_omu = PTHREAD_MUTEX_INITIALIZER;
VkCommandBuffer vcap_cb_begin(void) {
    if (!vka_init()) return VK_NULL_HANDLE;
    pthread_mutex_lock(&g_omu);
    if (!g_ocp) {
        VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = V.qf};
        VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
        if (vk.vkCreateCommandPool(V.dev, &pi, NULL, &g_ocp) || ((ai.commandPool = g_ocp), vk.vkAllocateCommandBuffers(V.dev, &ai, &g_ocb))) { g_ocp = VK_NULL_HANDLE; pthread_mutex_unlock(&g_omu); return VK_NULL_HANDLE; }
    }
    vk.vkResetCommandBuffer(g_ocb, 0);
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    vk.vkBeginCommandBuffer(g_ocb, &bi);
    vka_barrier(g_ocb);   // after everything submitted before it
    return g_ocb;         // g_omu stays held until vcap_cb_run
}
int vcap_cb_run(VkCommandBuffer cb) {
    vka_barrier(cb);
    VkMemoryBarrier mb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_MEMORY_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
    vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &mb, 0, NULL, 0, NULL);
    int ok = 0; VkFence f = VK_NULL_HANDLE; VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    if (!vk.vkEndCommandBuffer(cb) && !vk.vkCreateFence(V.dev, &fi, NULL, &f)) {
        VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cb};
        pthread_mutex_lock(&V.qmu); VkResult r = vka_hung() ? VK_ERROR_DEVICE_LOST : vk.vkQueueSubmit(V.q, 1, &si, f); pthread_mutex_unlock(&V.qmu);
        ok = !r && !vk.vkWaitForFences(V.dev, 1, &f, VK_TRUE, 30000000000ull);
        if (!ok) LOG("[RED] vk: capture / replay copy: submit %d, fence not reached in 30 s", r);
        if (ok || r) vk.vkDestroyFence(V.dev, f, NULL);   // a fence the GPU may still signal is left alone
    }
    pthread_mutex_unlock(&g_omu);
    return ok;
}
int vcap_hbuf_make(vcap_hbuf *h, VkDeviceSize n) {
    memset(h, 0, sizeof *h); if (!n) n = 16;
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = n, .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    if (vk.vkCreateBuffer(V.dev, &bi, NULL, &h->b)) return 0;
    VkMemoryRequirements mr; vk.vkGetBufferMemoryRequirements(V.dev, h->b, &mr);
    uint32_t t = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0);
    if (t == UINT32_MAX) t = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = t};
    void *p = NULL;
    if (t == UINT32_MAX || vk.vkAllocateMemory(V.dev, &ai, NULL, &h->m) || vk.vkBindBufferMemory(V.dev, h->b, h->m, 0) || vk.vkMapMemory(V.dev, h->m, 0, VK_WHOLE_SIZE, 0, &p)) { vcap_hbuf_free(h); return 0; }
    h->p = p; h->n = n; return 1;
}
void vcap_hbuf_free(vcap_hbuf *h) { if (h->b) vk.vkDestroyBuffer(V.dev, h->b, NULL); if (h->m) vk.vkFreeMemory(V.dev, h->m, NULL); memset(h, 0, sizeof *h); }

// ---------- Image contents ----------
_Static_assert(sizeof(cap_tsub) == sizeof(PnVkbCapSub) && offsetof(cap_tsub, bytes) == offsetof(PnVkbCapSub, bytes), "PnVkbCapSub is cap_tsub");
uint32_t vcap_subs(const vka_img *im, cap_tsub **subs, uint64_t *total) {
    uint32_t n = pn_vkb_cap_subs(im, NULL, 0, total);
    *subs = n ? calloc(n, sizeof **subs) : NULL;
    if (*subs) pn_vkb_cap_subs(im, (PnVkbCapSub *)*subs, n, total);
    return *subs ? n : 0;
}
VkDeviceSize vcap_sub_off(const cap_tsub *subs, uint32_t i) { VkDeviceSize o = 0; for (uint32_t j = 0; j < i; j++) o += (subs[j].bytes + 15) & ~15ull; return o; }
void vcap_img_copy(VkCommandBuffer cb, vka_img *im, const cap_tsub *subs, uint32_t nsub, VkBuffer b, int to_image) {
    VkBufferImageCopy *c = calloc(nsub ? nsub : 1, sizeof *c); VkDeviceSize off = 0;
    for (uint32_t i = 0; i < nsub; i++) {
        VkImageAspectFlags a = pn_vkb_cap_aspect(im, subs[i].plane);
        c[i] = (VkBufferImageCopy){off, 0, 0, {a, subs[i].level, subs[i].slice, 1}, {0, 0, 0}, {subs[i].w, subs[i].h, subs[i].d}};
        off += (subs[i].bytes + 15) & ~15ull;
    }
    if (to_image) vka_tex_own(im, cb);   // (a zero-shared image gets memory of its own first)
    vka_barrier(cb);
    if (to_image) vk.vkCmdCopyBufferToImage(cb, b, im->img, VK_IMAGE_LAYOUT_GENERAL, nsub, c);
    else vk.vkCmdCopyImageToBuffer(cb, im->img, VK_IMAGE_LAYOUT_GENERAL, b, nsub, c);
    vka_barrier(cb);
    free(c);
}
uint8_t *vcap_img_level0(vka_img *im, size_t *n) {
    cap_tsub *all; uint64_t total; uint32_t ns = vcap_subs(im, &all, &total);
    if (!ns || !im->inited) { free(all); return NULL; }
    cap_tsub s = all[0]; free(all);   // plane 0, level 0, layer 0
    vcap_hbuf h; if (!vcap_hbuf_make(&h, s.bytes)) return NULL;
    VkCommandBuffer cb = vcap_cb_begin(); uint8_t *out = NULL;
    if (cb) { vcap_img_copy(cb, im, &s, 1, h.b, 0); if (vcap_cb_run(cb) && (out = malloc((size_t)s.bytes))) { memcpy(out, h.p, (size_t)s.bytes); *n = (size_t)s.bytes; } }
    vcap_hbuf_free(&h);
    return out;
}

// ---------- PNG ----------
static void be32(uint8_t *p, uint32_t v) { p[0] = v >> 24; p[1] = v >> 16; p[2] = v >> 8; p[3] = (uint8_t)v; }
static void png_chunk(FILE *f, const char *t, const uint8_t *d, uint32_t n) {
    uint8_t h[8]; be32(h, n); memcpy(h + 4, t, 4); fwrite(h, 1, 8, f); if (n) fwrite(d, 1, n, f);
    uLong c = crc32(0, h + 4, 4); if (n) c = crc32(c, d, n); uint8_t cc[4]; be32(cc, (uint32_t)c); fwrite(cc, 1, 4, f);
}
int vcap_png(const char *path, const uint8_t *px, uint32_t w, uint32_t h, VkFormat fmt, int flip) {
    size_t rowb = (size_t)w * 4 + 1; uint8_t *raw = malloc(rowb * h); if (!raw) return 0;
    if (!pn_vkb_cap_picture(px, w, h, (int32_t)fmt, flip != 0, raw)) {
        free(raw);
        return 0;
    }
    uLongf zn = compressBound((uLong)(rowb * h)); uint8_t *z = malloc(zn); int ok = 0;
    FILE *f = z ? fopen(path, "wb") : NULL;
    if (f && compress2(z, &zn, raw, (uLong)(rowb * h), 1) == Z_OK) {
        static const uint8_t sig[8] = {0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n'}; uint8_t ih[13];
        be32(ih, w); be32(ih + 4, h); ih[8] = 8; ih[9] = 6; ih[10] = ih[11] = ih[12] = 0;
        fwrite(sig, 1, 8, f); png_chunk(f, "IHDR", ih, 13); png_chunk(f, "IDAT", z, (uint32_t)zn); png_chunk(f, "IEND", NULL, 0);
        ok = !ferror(f);
    }
    if (f) ok &= !fclose(f);
    free(z); free(raw);
    return ok;
}

int vcap_digest(const tex_t *t, uint8_t md[32], uint64_t *bytes, uint32_t *w, uint32_t *hh, uint32_t *fmt, const char *png, int flip, cap_buf *pix) {
    gpb_finish();
    vka_img *im = t && t->serial ? vka_tex_acquire(t->serial) : NULL; if (!im) return 0;
    size_t n = 0; uint8_t *px = vcap_img_level0(im, &n);
    if (px) {
        plat_sha256(px, n, md); *bytes = n; *w = im->w; *hh = im->h; *fmt = (uint32_t)im->f.vk;
        if (pix) cap_buf_put(pix, px, n);
        if (png && *png && !vcap_png(png, px, im->w, im->h, im->f.vk, flip)) LOG("[vk] %s: no picture of VkFormat %d", png, im->f.vk);
        free(px);
    }
    vka_tex_drop(im);
    return px != NULL;
}

void vcap_iface(const prog_t *p, uint64_t out[6]) {
    memset(out, 0, 6 * sizeof *out);
    vka_progsh ps; if (!p || !vka_prog_shaders(p, &ps)) return;
    for (int st = 0; st < 6; st++) {
        const vka_shader *sh = ps.sh[st]; if (!sh || !sh->e) continue;
        plat_sha256_t c; uint8_t md[32]; plat_sha256_init(&c);
        uint64_t hd[3] = {sh->key, sh->e->bind_count, sh->e->vin_types}; plat_sha256_update(&c, hd, sizeof hd);
        plat_sha256_update(&c, &sh->e->vin_mask, sizeof sh->e->vin_mask);
        if (sh->b && sh->e->bind_count) plat_sha256_update(&c, sh->b, (size_t)sh->e->bind_count * sizeof *sh->b);
        plat_sha256_final(md, &c); memcpy(&out[st], md, 8); out[st] |= 1;
    }
}
void vcap_shlib_path(char *out, size_t n) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    const char *e = vka_rt_str(PnConfigStrId_Shlib);
#else
    const char *e = NULL;
#endif
    const char *l = vka_shader_lib_path();
    if (l && *l) snprintf(out, n, "%s", l);   // the one loaded: an older library of the same ABI while the update runs
    else if (e && *e) snprintf(out, n, "%s", e);
    else { const char *dir = dm_module_dir(); snprintf(out, n, "%s/shaders/" DMSH_VK_DIR_PREFIX "%s/" DMSH_VK_LIB_FILE, dir && *dir ? dir : ".", DMSH_VK_CHAIN); }
}

// ---------- The capture ----------
extern int dm_guest_stop_all(uint64_t timeout_ns) __attribute__((weak));
extern void dm_guest_resume_all(void) __attribute__((weak));
static cap_writer g_cap_w;
static cap_buf g_cap_px;   // the presented pixels, until the file is closed
static int g_cap_held;     // cap_stop ran: nvn_cap_submit_end undoes it
static int g_cap_stopped;  // and the guest threads did stop

extern char **environ;
static void cap_head(int frame) {
    cap_buf h = {0}; char line[2048], lib[1024];
#define KV(...) do { int n_ = snprintf(line, sizeof line, __VA_ARGS__); cap_buf_put(&h, line, (size_t)MIN(n_, (int)sizeof line - 1)); } while (0)
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    const char *commit = vka_rt_str(PnConfigStrId_BuildCommit), *tmp = vka_rt_str(PnConfigStrId_Temp), *pc = vka_rt_str(PnConfigStrId_Pcache);
#else
    const char *commit = NULL, *tmp = NULL, *pc = NULL;
#endif
    vcap_shlib_path(lib, sizeof lib);
    KV("format\t%u\n", CAP_VERSION); KV("ir_schema\t%u\n", IR_SCHEMA_VERSION); KV("backend\tvulkan\n"); KV("iface\t%d\n", VCAP_IFACE); KV("chain\t%s\n", DMSH_CHAIN); KV("vk_chain\t%s\n", DMSH_VK_CHAIN);
    KV("commit\t%s\n", commit && *commit ? commit : "unknown"); KV("title\t%s\n", DM_GAME_ID); KV("build\t%s\n", dm_main_build());
    KV("frame\t%d\n", frame); KV("frames\t1\n"); KV("mtl_frame\t%llu\n", (unsigned long long)vka_frame()); KV("vk_shlib\t%s\n", lib);
    if (pc && *pc) KV("vk_pcache\t%s\n", pc); else if (tmp && *tmp) { char dp[1100]; vka_pcache_name(dp, sizeof dp, tmp, vka_driver_tag(), VKA_PCACHE_GEN); KV("vk_pcache\t%s\n", dp); }   // (vka_pso.c's default)
    KV("device\t%s\n", V.props.deviceName);
    for (char **e = environ; e && *e; e++) if (!strncmp(*e, "DM_", 3) && strncmp(*e, "DM_NVN_CAPTURE=", 15)) KV("env\t%s\n", *e);
#undef KV
    cap_put(&g_cap_w, CAP_HEAD, 0, h.p, h.n, 0); cap_buf_free(&h);
    const char *lay = cap_layout(); cap_put(&g_cap_w, CAP_LAYT, 0, lay, strlen(lay), 0);
    snprintf(line, sizeof line, "tex_pool_n\t0\norigin_ll\t%d\nqueue_origin_ll\t%d\ndepth_zero\t%d\nnvn2\t%d\n", vka_origin_ll(), vka_queue_origin_ll(), vka_depth_zero(), vka_nvn2());
    cap_put(&g_cap_w, CAP_STAT, 0, line, strlen(line), 0);
}
static void mkdir_p(const char *path) {   // the capture's folder
    char d[1024]; strlcpy(d, path, sizeof d); char *s = strrchr(d, '/'); if (!s || s == d) return; *s = 0;
    for (char *p = d + 1; *p; p++) if (*p == '/') { *p = 0; mkdir(d, 0777); *p = '/'; }
    mkdir(d, 0777);
}

static const char *cap_setting(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    return vka_rt_str(PnConfigStrId_NvnCapture);
#else
    return NULL;
#endif
}
static void cap_log(const char *line) {
    LOG("%s", line);
}
static uint64_t cap_now(void) {
    return now_ns() - g_t0_ns;
}
static bool cap_start(const char *path, int frame) {
    gpb_finish();   // the replay's state in the header is the last submission's
    mkdir_p(path);
    if (!cap_open(&g_cap_w, path)) {
        CRED("cannot write %s (errno %d): capture off", path, errno);
        return false;
    }
    cap_head(frame);
    return true;
}
static void cap_chunk_begin(uint32_t tag, uint32_t submit, uint64_t n) {
    cap_begin(&g_cap_w, tag, submit, n);
}
static void cap_chunk_bytes(const void *p, size_t n) {
    cap_bytes(&g_cap_w, p, n);
}
static bool cap_end(uint64_t *raw) {
    *raw = g_cap_w.raw;
    cap_buf_free(&g_cap_px);
    return cap_close(&g_cap_w);
}
static void cap_stop(void) {
    gpb_finish();
    g_cap_held = 1;
    g_cap_stopped = dm_guest_stop_all && dm_guest_stop_all(200000000ull) == 0;
    static int once;
    if (!g_cap_stopped && dm_guest_stop_all && !once++) CRED("guest threads did not stop in 200 ms: continuing");
    gpb_sub_begin();
    gpb_sub_commit();
    gpb_finish();
    vka_cap_freeze_tex(1);
    vka_shadow_cap_prepare();
}
static int cap_record(uint32_t op, uint8_t *payload, uint32_t size, void *capture) {
    static const cap_ops ops = {pn_vkb_cap_addr, pn_vkb_cap_obj};
    return cap_rec_fields(op, payload, size, &ops, capture);
}
static bool cap_texture(int index, PnVkbCapTexture *e) {
    return vka_cap_treg(index, &e->texture, (view_t *)e->view, &e->has_view, &e->image, NULL, &e->id);
}
static int cap_textures(void) {
    int n = 0;
    vka_cap_treg(-1, NULL, NULL, NULL, NULL, &n, NULL);
    return n;
}
static bool cap_sampler(int id, PnTexSampler *p) {
    return vka_cap_sreg(id, (samp_par *)p, NULL);
}
static int cap_samplers(void) {
    samp_par p;
    int n = 0;
    vka_cap_sreg(-1, &p, &n);
    return n;
}
static const char *cap_read(vka_img *im, const PnVkbCapSub *all, uint32_t n, uint8_t *out) {
    const cap_tsub *subs = (const cap_tsub *)all;
    vcap_hbuf hb;
    if (!vcap_hbuf_make(&hb, vcap_sub_off(subs, n) + 16)) return "no readback buffer for a texture";
    const char *wrong = "no command buffer for a texture readback";
    VkCommandBuffer cb = vcap_cb_begin();
    if (cb) {
        vcap_img_copy(cb, im, subs, n, hb.b, 0);
        wrong = vcap_cb_run(cb) ? NULL : "a texture readback did not finish";
    }
    VkDeviceSize off = 0;
    for (uint32_t i = 0; i < n && !wrong; i++) {
        memcpy(out, hb.p + off, (size_t)subs[i].bytes);
        out += subs[i].bytes;
        off += (subs[i].bytes + 15) & ~15ull;
    }
    vcap_hbuf_free(&hb);
    return wrong;
}
static uint8_t cap_program(const prog_t *p, uint8_t (*key)[6][8], uint64_t (*iface)[6]) {
    uint8_t ok = 0;
    for (unsigned s = 0; s < p->nstage && s < 6; s++) {
        if (prog_key(p, s, (*key)[s])) ok |= (uint8_t)(1u << s);
    }
    vcap_iface(p, *iface);
    return ok;
}
static bool cap_presented(const tex_t *t, const char *png, PnVkbCapPresent *p, const uint8_t **px, size_t *n) {
    int ok = vcap_digest(t, p->sha256, &p->bytes, &p->width, &p->height, &p->pixfmt, png, vka_present_origin_ll(), &g_cap_px);   // the presented window's origin
    *px = g_cap_px.p;
    *n = g_cap_px.n;
    vka_shadow_cap_prepare();
    return ok;
}
_Static_assert(sizeof(cap_pres) == sizeof(PnVkbCapPresent) && sizeof(view_t) == sizeof(((PnVkbCapTexture *)0)->view) && sizeof(samp_par) == sizeof(PnTexSampler), "the capture's types");
_Static_assert(PN_VKB_CAP_TEXTURE == CAP_K_TEX && PN_VKB_CAP_TEXTURE_IN_RECORD == CAP_K_TEXIN && PN_VKB_CAP_PROGRAM == CAP_K_PROG && PN_VKB_CAP_DESC_POOL == CAP_K_DPOOL, "the kinds of PnNvnCapKind");
_Static_assert(PN_VKB_CAP_SYNC == CAP_K_SYNC && PN_VKB_CAP_SEGMENT == CAP_K_SEG && PN_VKB_CAP_MEMORY_POOL == CAP_K_POOL && CAP_K_N == 8, "the kinds of PnNvnCapKind");
static const PnVkbCapHost g_cap_host = {
    .setting = cap_setting,
    .log = cap_log,
    .now = cap_now,
    .start = cap_start,
    .begin = cap_chunk_begin,
    .bytes = cap_chunk_bytes,
    .close = cap_end,
    .stop = cap_stop,
    .record = cap_record,
    .shadow_on = vka_shadow_on,
    .page = vka_shadow_cap_page,
    .readable = nvn_host_readable,
    .pools = vka_pools,
    .texture = cap_texture,
    .textures = cap_textures,
    .sampler = cap_sampler,
    .samplers = cap_samplers,
    .cpu_written = vka_cap_cpuw,
    .image = vka_tex_acquire,
    .shared = vka_cap_shared,
    .live = vka_tex_live_refs,
    .release = vka_tex_drop,
    .read = cap_read,
    .program = cap_program,
    .desc_base = nvn_dpool_base,
    .presented = cap_presented,
};

// Hook: nvnQueueSubmitCommands, under the submit lock, before the submission is replayed
void nvn_cap_submit(int n, const uint64_t *h) {
    pn_vkb_cap_submit(&g_cap_host, h, n);
}
// After it: the threads cap_stop stopped run again
void nvn_cap_submit_end(void) {
    if (!g_cap_held) return;
    g_cap_held = 0;
    gpb_finish();
    vka_cap_freeze_tex(0);
    if (g_cap_stopped && dm_guest_resume_all) dm_guest_resume_all();
    g_cap_stopped = 0;
}
// Hook: nvnQueuePresentTexture, before the present is queued
void nvn_cap_present(const tex_t *t, const int crop[4]) {
    pn_vkb_cap_present(&g_cap_host, t, (const int32_t(*)[4])crop);
}
