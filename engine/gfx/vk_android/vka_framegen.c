// Frame generation in the present (Lossless Scaling's LSFG, ported from Eden in engine/gfx/vk_android/lsfg, GPL-3.0-or-later): the present thread hands each game frame here
// before it presents it (vka_fg_frame, one call in vka_present.c present_main). The frame's picture (the window texture's crop) is copied into the chain's input, the shared
// passes run, and the generated frames between the previous game frame and this one are written to images of their own, which the present shows before the game frame,
// each held for an equal share of the game's measured frame interval (display timing). The work is one command buffer per game frame on the replay's queue: it waits for the
// frame's own timeline value as the present does, and the presents after it read the outputs in queue order behind a full barrier. Off by default; the user's own
// Lossless.dll (the launcher finds it and passes DM_LSFG_DLL) is read once. Without NX_LSFG (a build without the GPL folder) every call reports "not in this build".
// Settings: DM_LSFG=1, DM_LSFG_MULT=2..4, DM_LSFG_TARGET=0|fps, DM_LSFG_FLOW=0 (auto: the optical flow at the game's own resolution) or 25..100 (%), changed while running by
// nxhost_framegen_set (the launcher's in-game settings). What makes the generated frames is a backend (vka_fg_backend.h, picked once by DM_FG_BACKEND); the rest is shared
#include "vka.h"
#include "../../include/pn_rt_env.h"
#include "vk_android.h"
#include "vka_hal.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <math.h>
#ifdef NX_LSFG
#include "lsfg/lsfg.h"
#include "../../include/pn_framegen.h"   // closed-loop pacing and bounded wait
#include "vka_fg_backend.h"   // what makes the generated frames: LSFG here
#endif

#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define FG_LIVE_BOOL(field, def) \
    ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? (atomic_load_explicit(&l_->field, memory_order_relaxed) ? 1 : 0) : (def); })
#define FG_LIVE_I32(field, def) \
    ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? atomic_load_explicit(&l_->field, memory_order_relaxed) : (def); })
#define FG_LIVE_U32(field, def) \
    ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? atomic_load_explicit(&l_->field, memory_order_relaxed) : (def); })
#else
#define FG_LIVE_BOOL(field, def) (def)
#define FG_LIVE_I32(field, def) (def)
#define FG_LIVE_U32(field, def) (def)
#endif

static _Atomic int g_on = -1, g_mult = 2, g_target, g_flow = 0, g_state, g_force_no_null_desc = -1;   // g_state: 0 off, 1 generating, 2 on and not generating, 3 getting ready, -1 unavailable; g_flow: 0 = auto (HAL recommended)
static char g_reason[256] = "off";
static pthread_mutex_t g_rmu = PTHREAD_MUTEX_INITIALIZER;
static void reason(const char *fmt, const char *a) { pthread_mutex_lock(&g_rmu); snprintf(g_reason, sizeof g_reason, fmt, a); pthread_mutex_unlock(&g_rmu); }

static void settings_init(void) {
    if (atomic_load(&g_force_no_null_desc) == -1) {
        int fexp = -1;
        int fval = vka_rt_force_no_null_desc() ? 1 : 0;
        atomic_compare_exchange_strong(&g_force_no_null_desc, &fexp, fval);
#ifdef NX_LSFG
        if (atomic_load(&g_force_no_null_desc) > 0) lsfg_chain_set_force_dummy(1);
#endif
    }
    int exp = -1;
    if (atomic_load(&g_on) != -1) return;
    int en = 0, mult = 2, target = 0, flow = 0;
    vka_rt_lsfg_env(&en, &mult, &target, &flow);
    atomic_store(&g_mult, mult);
    atomic_store(&g_target, target);
    atomic_store(&g_flow, flow);
    atomic_compare_exchange_strong(&g_on, &exp, en ? 1 : 0);
}

// let window display policy observe initialized requested FG state independently of rendering warm-up.
int nxhost_framegen_enabled(void) { settings_init(); return atomic_load(&g_on) > 0; }

void nxhost_framegen_set(int on, int multiplier, int target_rate, int flow_pct) {
    atomic_store(&g_mult, multiplier < 2 ? 2 : multiplier > 4 ? 4 : multiplier);
    atomic_store(&g_target, target_rate < 0 ? 0 : target_rate);
    atomic_store(&g_flow, flow_pct <= 0 ? 0 : flow_pct < 25 ? 25 : flow_pct > 100 ? 100 : flow_pct);
    atomic_store(&g_on, on ? 1 : 0);
    VLOG("frame generation: %s, x%d, target %d fps, flow %d%%", on ? "on" : "off", atomic_load(&g_mult), atomic_load(&g_target), atomic_load(&g_flow));
}

int nxhost_framegen_status(char *buf, int n) {
    settings_init();
    int st = atomic_load(&g_state);
    if (buf && n > 0) { pthread_mutex_lock(&g_rmu); snprintf(buf, (size_t)n, "%s", g_reason); pthread_mutex_unlock(&g_rmu); }
    return st;
}

#ifndef NX_LSFG
int vka_fg_frame(uint64_t serial, const int *crop, double period, uint64_t fence, int format,
                 double acq_s, double game_wait_s, vka_img **gen, double *hold, double *out_period, uint64_t *wait_ns) {
    (void)serial; (void)crop; (void)period; (void)fence; (void)format; (void)acq_s; (void)game_wait_s; (void)gen;
    settings_init();
    *hold = 0;
    *out_period = 0;
    *wait_ns = 0;
    if (atomic_load(&g_on) > 0) { atomic_store(&g_state, -1); reason("%s", "not in this build (built without NX_LSFG)"); vka_fps_fg(-1, 1); }
    return 0;
}
const char *nxhost_framegen_backend(void) { return ""; }
void nxhost_framegen_backend_set(const char *name) { (void)name; }
#else
enum { NFG = 4 };
static struct {
    int state;                         // 0 not tried, 1 ready (a backend loaded: be), -1 unavailable
    int ask;                           // the ask be was picked with (VKA_FG_ASK_*), valid while state is not 0: a different one chosen in game picks again
    const vka_fg_backend *be; int built; VkExtent2D ext; int flow;   // built: be is made for ext (and flow, when it uses one)
    vka_img *out[LSFG_MAX_GENERATIONS]; VkImageView out_view[LSFG_MAX_GENERATIONS];
    VkCommandPool pool; struct { VkCommandBuffer cb; VkFence fence; vka_img *held; int submitted; } fr[NFG]; unsigned fi;
    PnFgPacer pacer; int refused;      // submissions that failed in a row
    double out_period, longer_since;   // the output period the window's frame rate is set for, and since when a longer one is wanted
} F;

// The generator: the one running ("lsfg4", "lsfg", "zerofg"; "" before one loaded or when none could), for the launcher's overlay. A choice made in game
// (nxhost_framegen_backend_set: "lsfg4", "lsfg", "zerofg" or "auto") drops the running one at the next game frame and picks again, as DM_FG_BACKEND does at the start
static _Atomic int g_backend = -1, g_live_ask = -1;
const char *nxhost_framegen_backend(void) { int b = atomic_load(&g_backend); return b < 0 ? "" : pn_fg_backend_name(b); }
void nxhost_framegen_backend_set(const char *name) {
    int ask = pn_fg_backend_ask(name);
    if (ask == VKA_FG_ASK_UNKNOWN) { VRED("frame generation: generator %s chosen in game is not lsfg4, lsfg, zerofg or auto: ignored", name ? name : "(null)"); return; }
    atomic_store(&g_live_ask, ask);
}

static double mono_s(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void unavailable(const char *why, const char *a) {
    F.state = -1;
    atomic_store(&g_backend, -1);
    reason(why, a);
    atomic_store(&g_state, -1);
    VRED("frame generation unavailable: %s", g_reason);
}

// What the device has of what the shaders use: vka_dev.c enables every feature the GPU reports
static PnLsfgReadinessInput device_has(void) {
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES};
    VkPhysicalDeviceFeatures2 f2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f12};
    vk.vkGetPhysicalDeviceFeatures2(V.pd, &f2);
    VkFormatProperties rgba8, r8, rgba16f;
    vk.vkGetPhysicalDeviceFormatProperties(V.pd, VK_FORMAT_R8G8B8A8_UNORM, &rgba8);
    vk.vkGetPhysicalDeviceFormatProperties(V.pd, VK_FORMAT_R8_UNORM, &r8);
    vk.vkGetPhysicalDeviceFormatProperties(V.pd, VK_FORMAT_R16G16B16A16_SFLOAT, &rgba16f);
    const VkFormatFeatureFlags storage = VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT, linear = VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT;
    return (PnLsfgReadinessInput){
        .build_enabled = true,
        .shader_float16 = f12.shaderFloat16 != 0,
        .storage_extended_formats = f2.features.shaderStorageImageExtendedFormats != 0,
        .storage_write_without_format = f2.features.shaderStorageImageWriteWithoutFormat != 0,
        .storage_r8 = (r8.optimalTilingFeatures & storage) != 0, .linear_filter_r8 = (r8.optimalTilingFeatures & linear) != 0,
        .storage_rgba8 = (rgba8.optimalTilingFeatures & storage) != 0, .linear_filter_rgba8 = (rgba8.optimalTilingFeatures & linear) != 0,
        .storage_rgba16f = (rgba16f.optimalTilingFeatures & storage) != 0, .linear_filter_rgba16f = (rgba16f.optimalTilingFeatures & linear) != 0,
        .has_null_descriptor = V.null_desc != 0,
        .group_threads = V.props.limits.maxComputeWorkGroupInvocations, .shared_bytes = V.props.limits.maxComputeSharedMemorySize,
        .force_no_null_desc = atomic_load(&g_force_no_null_desc) > 0 || vka_rt_force_no_null_desc(),
    };
}
// What it lacks for LSFG 3.1, NULL = nothing. Null descriptors are not needed: a 1x1 image takes their place
static const char *device_miss(void) {
    static const char *const lacks[] = {[PnLsfgReadiness_MissingFloat16] = "shaderFloat16", [PnLsfgReadiness_MissingStorageFormat] = "storage images of R8, RGBA8 or RGBA16F, or writes to them without a format",
                                        [PnLsfgReadiness_MissingLinearFilter] = "filtered images of R8, RGBA8 or RGBA16F",
                                        [PnLsfgReadiness_SmallGroups] = "threads in a compute group or shared memory (LSFG 3.1 needs 1024 threads and 12 KiB)"};
    PnLsfgReadinessInput has = device_has();
    if (has.force_no_null_desc) lsfg_chain_set_force_dummy(1);
    PnLsfgReadiness r = pn_fg_evaluate_readiness(&has, NULL);
    if (r == PnLsfgReadiness_ReadyDummyDescFallback) VLOG("lsfg: nullDescriptor unavailable%s, using 1x1 zeroed dummy descriptor fallback", has.force_no_null_desc ? " (DM_VK_FORCE_NO_NULL_DESC=1)" : "");
    return r == PnLsfgReadiness_Ready || r == PnLsfgReadiness_ReadyDummyDescFallback ? NULL : lacks[r];
}

// ---------- LSFG 4, in Rust (crates/rt-vk-backend/src/framegen) ----------
extern const vka_fg_backend vka_fg_lsfg4;
static void lsfg_device(void) {   // (and the DLL of both LSFGs, which it reads)
    PnLsfgReadinessInput has = device_has();
    const VkPhysicalDeviceLimits *l = &V.props.limits;
    VkQueueFamilyProperties qf[16]; uint32_t n = 16; vk.vkGetPhysicalDeviceQueueFamilyProperties(V.pd, &n, qf);
    pn_vkb_fg_device(&(PnVkbFgDevice){
        .get_proc = (PnVkbFn (*)(void *, const char *))vk.vkGetDeviceProcAddr, .dll = pn_env_get("DM_LSFG_DLL"),
        .halves = has.shader_float16 && !pn_env_get("DM_LSFG_FP32"), .any_format_writes = has.storage_write_without_format,
        .group_threads = has.group_threads, .shared_bytes = has.shared_bytes, .timestamp_bits = V.qf < n ? qf[V.qf].timestampValidBits : 0,
        .storage_images = l->maxPerStageDescriptorStorageImages,
        .uniform_align = l->minUniformBufferOffsetAlignment, .timestamp_ns = l->timestampPeriod,
    });
}

// ---------- LSFG, the backend that reads the player's Lossless.dll ----------
static struct { lsfg_modules mods; lsfg_chain *chain; } L;
static int lsfg_load(char *why, int n) {
    const char *miss = device_miss();
    if (miss) { snprintf(why, (size_t)n, "the GPU lacks %s", miss); return 0; }
    return L.mods.n || pn_vkb_lsfg31_load(why, n);   // picked again in the same run (a switch back from ZeroFG in game): the DLL's modules are still here
}
_Static_assert(sizeof(lsfg_modules) == sizeof(PnLsfgShaderArchive) && offsetof(lsfg_modules, m) == offsetof(PnLsfgShaderArchive, modules), "the modules as Rust writes them");
static int lsfg_ready(char *why, int n) { return L.mods.n ? 1 : pn_vkb_lsfg31_ready((PnLsfgShaderArchive *)&L.mods, why, n); }
static int lsfg_build(VkExtent2D e, int flow, vka_img *const outs[LSFG_MAX_GENERATIONS], VkImageView views[LSFG_MAX_GENERATIONS]) {
    VkImage imgs[LSFG_MAX_GENERATIONS];
    for (int i = 0; i < LSFG_MAX_GENERATIONS; i++) imgs[i] = outs[i]->img;
    uint64_t t0 = now_ns();
    int eff_flow = flow > 0 ? flow : (int)vka_hal_recommended_flow_pct();
    L.chain = lsfg_chain_new(&L.mods, e, eff_flow / 100.0f, imgs, views);
    if (!L.chain) return 0;
    VLOG("frame generation: chain for %ux%u made in %.1f ms", e.width, e.height, (now_ns() - t0) / 1e6);
    return 1;
}
static VkImage lsfg_input(uint64_t count) { return lsfg_chain_input(L.chain, count); }
static size_t lsfg_record(VkCommandBuffer cb, unsigned slot, uint64_t count, int warm, size_t ng) {
    (void)slot;
    if (warm) lsfg_chain_shared(L.chain, cb, count);
    for (size_t g = 0; g < ng; g++) lsfg_chain_generate(L.chain, cb, count, ng, g);
    return ng;
}
static void lsfg_free(void) { lsfg_chain_free(L.chain); L.chain = NULL; }
static int lsfg_debug(lsfg_dbg_img *out, int max) { return lsfg_chain_debug_images(L.chain, out, max); }
static const vka_fg_backend LSFG = {"lsfg", NFG, 1, lsfg_load, lsfg_ready, lsfg_build, NULL, lsfg_input, lsfg_record, lsfg_free, lsfg_debug};

// The backend, picked once when frame generation first runs (DM_FG_BACKEND, vka_fg_backend.h); one log line says which and why
#ifdef NX_ZEROFG
extern const vka_fg_backend vka_fg_zerofg;   // vka_fg_zerofg.c
#endif
static const vka_fg_backend *const BACKENDS[VKA_FG_NBACKENDS] = {[VKA_FG_LSFG] = &LSFG, [VKA_FG_LSFG4] = &vka_fg_lsfg4,
#ifdef NX_ZEROFG
    [VKA_FG_ZEROFG] = &vka_fg_zerofg,
#endif
};
static int load(void) {
    if (F.state) return F.state > 0;
    const char *e = pn_env_get("DM_FG_BACKEND");
    int live = atomic_load(&g_live_ask), ask = pn_fg_backend_ask(e), built[VKA_FG_NBACKENDS], order[VKA_FG_NBACKENDS];
    if (live >= 0) { ask = live; e = pn_fg_backend_ask_name(live); }   // chosen in game since the start
    F.ask = ask;
    for (int b = 0; b < VKA_FG_NBACKENDS; b++) built[b] = BACKENDS[b] != NULL;
    if (ask == VKA_FG_ASK_UNKNOWN) VRED("frame generation: DM_FG_BACKEND=%s is not lsfg4, lsfg, zerofg or auto: auto", e);
    if (ask != VKA_FG_ASK_ZEROFG) lsfg_device();
    int n = pn_fg_backend_order(ask, built, order);
    if (!n) { unavailable("DM_FG_BACKEND=%s: not in this build", e); return 0; }
    char why[VKA_FG_NBACKENDS][200];
    for (int i = 0; i < n; i++) {
        const vka_fg_backend *b = BACKENDS[order[i]];
        why[i][0] = 0;
        if (!b->load(why[i], (int)sizeof why[i])) continue;
        if (ask != VKA_FG_ASK_AUTO && ask != VKA_FG_ASK_UNKNOWN) VLOG("frame generation: %s (DM_FG_BACKEND=%s)", b->name, e);
        else if (!i) VLOG("frame generation: %s (auto: %s)", b->name, order[i] == VKA_FG_LSFG ? "Lossless.dll loaded" : "LSFG is not in this build");
        else VLOG("frame generation: %s (auto: %s not available: %s)", b->name, BACKENDS[order[0]]->name, why[0]);
        F.be = b; F.state = 1; atomic_store(&g_backend, order[i]);
        return 1;
    }
    if (n == 1) { unavailable("%s", why[0]); return 0; }
    char all[420]; snprintf(all, sizeof all, "%s: %s; %s: %s", BACKENDS[order[0]]->name, why[0], BACKENDS[order[1]]->name, why[1]);
    unavailable("%s", all);
    return 0;
}

// A refused submit can leave even a built chain unusable. Keep its owner and
// all references until idle, without spending the hang timeout every frame.
static uint64_t retry_teardown;
static int teardown(void) {
    if (!F.built && !F.out[0]) return 1;
    if (!vka_hung() && now_ns() < retry_teardown) return 0;
    if (!vka_queue_idle() && !vka_hung()) {
        retry_teardown = now_ns() + 1000000000ull;
        return 0;
    }
    retry_teardown = 0;
    for (int i = 0; i < NFG; i++) if (F.fr[i].held) { vka_tex_drop(F.fr[i].held); F.fr[i].held = NULL; }
    if (F.be) F.be->free();
    F.built = 0;
    for (int i = 0; i < LSFG_MAX_GENERATIONS; i++) {
        if (F.out_view[i]) vk.vkDestroyImageView(V.dev, F.out_view[i], NULL);
        F.out_view[i] = VK_NULL_HANDLE;
        if (F.out[i]) vka_tex_drop(F.out[i]);   // the last reference: destroyed by vka_tex.c (with the views the present made of it)
        F.out[i] = NULL;
    }
    pn_fg_pacer_init(&F.pacer); F.out_period = 0; F.longer_since = 0;
    return 1;
}

// An output as a vka_img, so the present shows it as it shows the window texture (blit or the rotated copy) and keeps it alive while it reads it
static vka_img *out_new(VkExtent2D e, int i, VkImageView *view) {
    vka_img *im = calloc(1, sizeof *im);
    if (!im) return NULL;
    im->serial = 0xF6000000ull + (uint64_t)i; im->refs = 1; im->inited = 1; im->gpu_owned = 1;
    im->f = (vka_fmt){VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM, 0, 0, 4, 1, 1};
    im->d.target = NVN_TEXTURE_TARGET_2D; im->d.width = e.width; im->d.height = e.height;
    im->usage = VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    im->aspect = VK_IMAGE_ASPECT_COLOR_BIT; im->w = e.width; im->h = e.height; im->depth = im->layers = im->levels = im->samples = 1;
    VkImageCreateInfo ci = {VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = im->f.vk, .extent = {e.width, e.height, 1}, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = im->usage};
    VkResult r = vk.vkCreateImage(V.dev, &ci, NULL, &im->img);
    VkMemoryRequirements mr = {0}; if (!r) vk.vkGetImageMemoryRequirements(V.dev, im->img, &mr);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0)};
    if (!r && ai.memoryTypeIndex == UINT32_MAX) r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (!r) r = vk.vkAllocateMemory(V.dev, &ai, NULL, &im->m.dm);   // its own allocation (vka_imem with no block; size 0: not in the image memory stats)
    if (!r) r = vk.vkBindImageMemory(V.dev, im->img, im->m.dm, 0);
    VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = im->img, .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = im->f.vk, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    if (!r) r = vk.vkCreateImageView(V.dev, &vi, NULL, view);
    if (r) { VRED("frame generation: output image %ux%u: %d", e.width, e.height, r); vka_tex_drop(im); return NULL; }
    return im;
}
vka_img *vka_fg_image_new(VkExtent2D e, int i, VkImageView *view) { return out_new(e, i, view); }   // for a backend's own images (vka_fg_backend.h)

// The window texture's own format when it shares an image of another format (vka_tex.c same_shape; vka_present.c present_fmt presents it through a view in that format),
// else VK_FORMAT_UNDEFINED. Fire Emblem Fortune's Weave's RGBA8 window textures can lie over its A2B10G10R10 target's image when that image is still alive at their first
// use: a blit reads the image's format, the chain got the RGBA8 bits as 10:10:10:2, and every generated frame was blue/violet noise while the game's own frames were clean.
static VkFormat own_fmt(const vka_img *im, int format) {
    VkFormat own = (VkFormat)pn_tex_raw_unorm_twin(im->f.vk); vka_fmt wf;
    if (!format || !vka_fmt_of(format, &wf)) return VK_FORMAT_UNDEFINED;
    VkFormat w = (VkFormat)pn_tex_raw_unorm_twin(wf.vk);
    if (w == own || !(pn_tex_formats_has(&im->fl, im->f.vk, w) || pn_tex_formats_has(&im->fl, im->f.vk, wf.vk))) return VK_FORMAT_UNDEFINED;
    return w;
}

static int rebuild_now(VkExtent2D e, int flow) {
    if (!teardown()) return 0;
    for (int i = 0; i < LSFG_MAX_GENERATIONS; i++) if (!(F.out[i] = out_new(e, i, &F.out_view[i]))) { teardown(); return 0; }
    if (!F.be->build(e, flow, F.out, F.out_view)) { teardown(); return 0; }
    F.built = 1;
    F.ext = e;
    F.flow = flow;
    return 1;
}
// On the present thread, which the game's thread waits for: the gates' time stands still meanwhile (vka_gate_host_stall), or a GPU wait for the game's next signal
// ran out during the chain's 327 ms and banned its event for the rest of the run
static int rebuild(VkExtent2D e, int flow) { vka_gate_host_stall(1); int ok = rebuild_now(e, flow); vka_gate_host_stall(0); return ok; }

// DM_LSFG_DUMP=<n> (live; set it again to another value to dump again): the next n game frames that generate write their chain's images and their generated frames as
// PNGs into the DM_CTL folder (lsfg-<count>-<name>.png), after the frame generation's submission is done; the present waits for it (a diagnostic: the frame hitches).
// RGBA8 as it is, R8 as grey, RGBA16F (motion) channel by channel as grey around 128 scaled to the largest magnitude, logged
static float half_f(uint16_t h) {
    uint32_t s = h >> 15, e = h >> 10 & 31, m = h & 1023; float v = e == 0 ? m / 16777216.0f : e == 31 ? 65504.0f : (1.0f + m / 1024.0f) * (float)(1u << e) / 32768.0f;
    return s ? -v : v;
}
static void fg_dump(unsigned k, uint64_t count, size_t ng) {
    lsfg_dbg_img im[16]; int n = F.be->debug_images ? F.be->debug_images(im, 12) : 0;   // (none: the generated frames only)
    for (size_t g = 0; g < ng && n < 16; g++) { static const char *gn[3] = {"gen0", "gen1", "gen2"}; im[n++] = (lsfg_dbg_img){F.out[g]->img, F.ext, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_LAYOUT_GENERAL, gn[g]}; }
    VkDeviceSize off[16], tot = 0;
    for (int i = 0; i < n; i++) { int bpp = im[i].fmt == VK_FORMAT_R8_UNORM ? 1 : im[i].fmt == VK_FORMAT_R16G16B16A16_SFLOAT ? 8 : 4; off[i] = tot; tot += ((VkDeviceSize)im[i].ext.width * im[i].ext.height * bpp + 255) & ~(VkDeviceSize)255; }
    vk.vkWaitForFences(V.dev, 1, &F.fr[k].fence, VK_TRUE, 2000000000ull);
    VkBuffer buf = VK_NULL_HANDLE; VkDeviceMemory mem = VK_NULL_HANDLE; void *map = NULL; VkCommandBuffer cb = VK_NULL_HANDLE; VkFence fe = VK_NULL_HANDLE;
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = tot, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    VkResult r = vk.vkCreateBuffer(V.dev, &bi, NULL, &buf);
    VkMemoryRequirements mr = {0}; if (!r) vk.vkGetBufferMemoryRequirements(V.dev, buf, &mr);
    uint32_t t = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = t};
    if (!r && t == UINT32_MAX) r = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    if (!r) r = vk.vkAllocateMemory(V.dev, &ai, NULL, &mem);
    if (!r) r = vk.vkBindBufferMemory(V.dev, buf, mem, 0);
    if (!r) r = vk.vkMapMemory(V.dev, mem, 0, VK_WHOLE_SIZE, 0, &map);
    static VkCommandBuffer dcb;   // (one for every dump, from the frame generation's pool: the table has no vkFreeCommandBuffers)
    VkCommandBufferAllocateInfo ca = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = F.pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    if (!r && !dcb) r = vk.vkAllocateCommandBuffers(V.dev, &ca, &dcb);
    cb = dcb; if (!r) vk.vkResetCommandBuffer(cb, 0);
    VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    if (!r) r = vk.vkCreateFence(V.dev, &fi, NULL, &fe);
    if (!r) {
        VkCommandBufferBeginInfo cbi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
        vk.vkBeginCommandBuffer(cb, &cbi); vka_barrier(cb);
        for (int i = 0; i < n; i++) { VkBufferImageCopy c = {off[i], 0, 0, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, 0, 0}, {im[i].ext.width, im[i].ext.height, 1}}; vk.vkCmdCopyImageToBuffer(cb, im[i].img, im[i].layout, buf, 1, &c); }
        VkMemoryBarrier mb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
        vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &mb, 0, NULL, 0, NULL);
        vk.vkEndCommandBuffer(cb);
        VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cb};
        pthread_mutex_lock(&V.qmu); r = vk.vkQueueSubmit(V.q, 1, &si, fe); pthread_mutex_unlock(&V.qmu);
        if (!r) r = vk.vkWaitForFences(V.dev, 1, &fe, VK_TRUE, 2000000000ull);
    }
    char line[600]; int o = snprintf(line, sizeof line, "frame generation: dump of game frame %llu (%zu generated, %ux%u, flow %d%%):", (unsigned long long)count, ng, F.ext.width, F.ext.height, F.flow);
    for (int i = 0; !r && i < n; i++) {
        int w = (int)im[i].ext.width, h = (int)im[i].ext.height; uint8_t *rgb = malloc((size_t)w * h * 3); if (!rgb) break;
        const uint8_t *s = (const uint8_t *)map + off[i]; float mx[3] = {0, 0, 0};
        if (im[i].fmt == VK_FORMAT_R16G16B16A16_SFLOAT) {
            const uint16_t *p = (const uint16_t *)s;
            for (size_t q = 0; q < (size_t)w * h; q++) for (int c = 0; c < 3; c++) { float v = fabsf(half_f(p[4 * q + c])); if (v > mx[c] && v < 65504.0f) mx[c] = v; }
            for (size_t q = 0; q < (size_t)w * h; q++) for (int c = 0; c < 3; c++) { float v = mx[c] > 0 ? half_f(p[4 * q + c]) / mx[c] : 0; if (v > 1) v = 1; if (v < -1) v = -1; rgb[3 * q + c] = (uint8_t)(128 + v * 127); }
        } else if (im[i].fmt == VK_FORMAT_R8_UNORM) { for (size_t q = 0; q < (size_t)w * h; q++) rgb[3 * q] = rgb[3 * q + 1] = rgb[3 * q + 2] = s[q]; }
        else { for (size_t q = 0; q < (size_t)w * h; q++) { rgb[3 * q] = s[4 * q]; rgb[3 * q + 1] = s[4 * q + 1]; rgb[3 * q + 2] = s[4 * q + 2]; } }
        char path[1200]; snprintf(path, sizeof path, "%s/lsfg-%llu-%s.png", vka_ctl_dir(), (unsigned long long)count, im[i].name);
        int ok = vka_png_rgb(path, rgb, w, h); free(rgb);
        if (o < (int)sizeof line) o += snprintf(line + o, sizeof line - (size_t)o, " %s %dx%d%s", im[i].name, w, h, ok ? "" : " (not written)");
        if (im[i].fmt == VK_FORMAT_R16G16B16A16_SFLOAT && o < (int)sizeof line) o += snprintf(line + o, sizeof line - (size_t)o, " [max %.3g %.3g %.3g]", mx[0], mx[1], mx[2]);
    }
    if (r) VLOG("frame generation: dump of game frame %llu failed (%d)", (unsigned long long)count, r); else VLOG("%s", line);
    if (fe) vk.vkDestroyFence(V.dev, fe, NULL);
    if (buf) vk.vkDestroyBuffer(V.dev, buf, NULL);
    if (mem) vk.vkFreeMemory(V.dev, mem, NULL);
}

static int fence_step(void *f) { return (int)vk.vkWaitForFences(V.dev, 1, (VkFence *)f, VK_TRUE, 100000000ull); }
int vka_fg_frame(uint64_t serial, const int *crop, double period, uint64_t fence, int format,
                 double acq_s, double game_wait_s, vka_img **gen, double *hold, double *out_period, uint64_t *wait_ns) {
    settings_init();
    *hold = 0;
    *out_period = 0;
    *wait_ns = 0;
    if (vka_hung()) return 0;
    int raw_flow = atomic_load(&g_flow);
    int flow = raw_flow > 0 ? raw_flow : (int)vka_hal_live_lsfg_flow_pct();
    if (raw_flow <= 0 && F.be == &vka_fg_lsfg4) flow = (int)pn_vkb_fg_auto_flow(F.pacer.smoothed_interval);   // by the time it takes
    if (flow < 25) flow = 25;
    if (flow > 100) flow = 100;
    int on = atomic_load(&g_on) > 0, mult = atomic_load(&g_mult), target = atomic_load(&g_target);
    int live = atomic_load(&g_live_ask);
    if (retry_teardown && !teardown()) return 0;
    if (F.state && pn_fg_backend_switch(live, F.ask)) {   // another generator chosen in game: drop this one (or its failure) and pick again
        VLOG("frame generation: %s chosen in game (was %s)", pn_fg_backend_ask_name(live), F.be ? F.be->name : "unavailable");
        if (!teardown()) return 0;
        F.state = 0; F.be = NULL; atomic_store(&g_backend, -1);
    }
    if (!on) {
        if (F.built && teardown()) { VLOG("frame generation off"); }
        // Off forgets a failure (LSFG without its DLL, say): the overlay and the panel say off, and the next on tries the choice again
        if (F.state < 0) { F.state = pn_fg_backend_state_when_off(F.state); F.be = NULL; atomic_store(&g_backend, -1); }
        atomic_store(&g_state, 0); reason("%s", "off");
        vka_fps_fg(0, 1);
        return 0;
    }
    if (!load()) { vka_fps_fg(-1, 1); return 0; }
    char why[200];
    int ready = F.be->ready ? F.be->ready(why, (int)sizeof why) : 1;
    if (ready < 0 && BACKENDS[VKA_FG_ZEROFG] && pn_fg_backend_gives_way(F.ask)) { VLOG("frame generation: ZeroFG instead (auto: %s)", why); atomic_store(&g_live_ask, VKA_FG_ASK_ZEROFG); return 0; }
    if (ready < 0) { unavailable("%s", why); vka_fps_fg(-1, 1); return 0; }
    if (!ready) { reason("%s", why); atomic_store(&g_state, 3); vka_fps_fg(2, 1); return 0; }
    if (vka_hal_live_lsfg_paused()) {
        F.pacer.warm_streak = 0; F.pacer.prev_ng = 0;
        if (atomic_exchange(&g_state, 2) != 2) {
            reason("%s", "paused (thermal or memory pressure)");
            VLOG("frame generation: paused by adaptive controller (thermal or memory pressure)");
        }
        vka_fps_fg(2, 1);
        return 0;
    }
    // The game's frame period is never shorter than the host's frame limit allows (hle_fpslock.c): a game that asks for interval 1 (16.7 ms) but is held to 30 fps has two
    // refreshes of a 60 Hz panel a frame, room for one generated frame, and its output rate is 60, not 120. Donkey Kong Bananza's presents ride the host's tick
    // (DM_PRESENT_INTERVAL=display, 8.3 ms at 120 Hz) whatever its limit
    int nxhost_fps_limit_get(void) __attribute__((weak)), nxhost_fps_decoupled(void) __attribute__((weak));
    { int lim = &nxhost_fps_limit_get ? nxhost_fps_limit_get() : 0; if (lim > 0 && period < 1.0 / lim) period = 1.0 / lim; }
    // The window's frame rate: a shorter output period at once, a longer one only after it held for 2 s. DKB switches its own present interval between 1 and 2 (60 and
    // 30 fps) many times a minute, and each switch would change the panel's mode (120 <-> 60 Hz); the generated frames are paced by hold, not by the panel's rate
    double want = target > 0 ? 1.0 / target : period / (mult < 2 ? 2 : mult > 4 ? 4 : mult), tnow = mono_s();
    if (F.out_period <= 0 || want < F.out_period - 1e-4) { F.out_period = want; F.longer_since = 0; }
    else if (want > F.out_period + 1e-4) { if (!F.longer_since) F.longer_since = tnow; else if (tnow - F.longer_since >= 2.0) { F.out_period = want; F.longer_since = 0; } }
    else F.longer_since = 0;
    *out_period = F.out_period;
    vka_img *im = vka_tex_acquire(serial);
    if (!im) return 0;
    int cx = 0, cy = 0, cw = (int)im->w, ch = (int)im->h;
    if (crop && crop[2] > 0 && crop[3] > 0) { cx = crop[0]; cy = crop[1]; cw = crop[2]; ch = crop[3]; }
    if (im->rsc && crop && crop[2] > 0 && crop[3] > 0 && !vka_rs_rect(im, &cx, &cy, &cw, &ch)) { cx = cy = 0; cw = (int)im->w; ch = (int)im->h; }   // DM_RES_SCALE: the crop in a scaled window texture's pixels (the chain is then made at that size, as the present reads it)
    VkFormatProperties fp = {0}; vk.vkGetPhysicalDeviceFormatProperties(V.pd, im->f.vk, &fp);
    if (!im->inited || im->aspect != VK_IMAGE_ASPECT_COLOR_BIT || im->f.kind || im->samples != 1 || !(fp.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_SRC_BIT) || cw <= 0 || ch <= 0) {
        VRED_ONCE("frame generation: window texture serial %llu (format %#x) cannot be copied into the chain: not generating", (unsigned long long)im->serial, im->d.format);
        vka_tex_drop(im); F.pacer.warm_streak = 0; atomic_store(&g_state, 2); vka_fps_fg(2, 1); return 0;
    }
    // A window texture over an image of another format: copied bit for bit (both 32-bit formats, one sample) into the RGBA8 input (lsfg_chain.c LSFG_FORMAT), so the chain reads it in its own format.
    // Any other format has no such copy into the input: no frame generated
    VkFormat wv = own_fmt(im, format);
    if (wv && (wv != VK_FORMAT_R8G8B8A8_UNORM || !(fp.optimalTilingFeatures & VK_FORMAT_FEATURE_TRANSFER_SRC_BIT) || !(im->usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT))) {
        VRED_ONCE("frame generation: window texture serial %llu (NVN format %#x, VkFormat %d) shares an image of VkFormat %d (owner serial %llu) and cannot be copied into the chain in its own format: not generating",
                  (unsigned long long)serial, format, wv, im->f.vk, (unsigned long long)im->serial);
        vka_tex_drop(im); F.pacer.warm_streak = 0; atomic_store(&g_state, 2); vka_fps_fg(2, 1); return 0;
    }
    if (wv) { static int told; if (!told++) VLOG("frame generation: window texture serial %llu (NVN format %#x, VkFormat %d) shares an image of VkFormat %d (owner serial %llu): copied in its own format",
                                                (unsigned long long)serial, format, wv, im->f.vk, (unsigned long long)im->serial); }
    VkExtent2D e = {(uint32_t)cw, (uint32_t)ch};
    if (!F.built || F.ext.width != e.width || F.ext.height != e.height || (F.be->uses_flow && F.flow != flow)) {
        if (!rebuild(e, flow)) { vka_tex_drop(im); if (retry_teardown) return 0; unavailable("%s", "the frame generation chain could not be made (see the [RED] lines)"); vka_fps_fg(-1, 1); return 0; }
    }
    F.pacer.decoupled = &nxhost_fps_decoupled && nxhost_fps_decoupled();   // the game's speed follows its measured rate (hle_fpslock.c sead_rate), not only held by the limiter
    F.pacer.min_base = (float)FG_LIVE_U32(lsfg_min_fps, 30u);   // its floor (live)
    // DM_VK_FG_REFRESH_CAP=0: no cap (a driver whose display timing reports a refresh the panel does not run at)
    uint64_t rns = FG_LIVE_BOOL(fg_refresh_cap, 1) ? vka_refresh_ns() : 0;
    uint64_t count = F.pacer.frame_count;
    // break FIFO/display_timing slowdown feedback loop in pn_fg_pacer_step
    PnFgPaceInput pi = {LSFG_MAX_GENERATIONS, mult, target, period, rns, mono_s(), acq_s, game_wait_s};
    PnFgPaceOutput po = {0};
    pn_fg_pacer_step(&F.pacer, &pi, &po);
    int warm = po.warm, capped = po.capped;
    size_t ng = po.ng;
    { static int was_thr, nthr;
      if (po.throttled && (!was_thr || nthr < 4) && nthr < 16) {
          nthr++;
          VLOG("frame generation: display backpressure detected (acq %.1f ms, game wait %.1f ms, smoothed %.1f ms -> %.1f ms, period %.1f ms)",
               acq_s * 1e3, game_wait_s * 1e3, F.pacer.smoothed_interval * 1e3, po.interval_s * 1e3, period * 1e3);
      }
      was_thr = po.throttled; }

    unsigned k = F.fi++ % (unsigned)F.be->slots;
    if (!F.fr[k].cb) {
        if (!F.pool) { VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = V.qf}; vk.vkCreateCommandPool(V.dev, &pi, NULL, &F.pool); }
        VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = F.pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
        VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, .flags = VK_FENCE_CREATE_SIGNALED_BIT};
        vk.vkAllocateCommandBuffers(V.dev, &ai, &F.fr[k].cb); vk.vkCreateFence(V.dev, &fi, NULL, &F.fr[k].fence);
    }
    if (F.fr[k].submitted) {
        VkResult wait = (VkResult)pn_fg_wait_bounded(fence_step, vka_hung, &F.fr[k].fence, VK_TIMEOUT);   // 100 ms steps until a GPU hang (rt-framegen)
        if (wait != VK_SUCCESS) {
            if (wait == VK_ERROR_DEVICE_LOST) vka_device_lost("vkWaitForFences on a frame generation submission");
            // The old input can still be in use. Skip the new one and leave the fence and command buffer for a later wait.
            vka_tex_drop(im); F.pacer.frame_count = count; F.pacer.warm_streak = 0; F.pacer.issued = 0; F.pacer.prev_ng = 0;
            return 0;
        }
    }
    if (F.fr[k].held) { vka_tex_drop(F.fr[k].held); F.fr[k].held = NULL; }
    vk.vkResetFences(V.dev, 1, &F.fr[k].fence);
    VkCommandBuffer cb = F.fr[k].cb; vk.vkResetCommandBuffer(cb, 0);
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    vk.vkBeginCommandBuffer(cb, &bi);
    vka_barrier(cb);   // the replay's writes to the window texture, and the presents still reading the outputs (earlier submissions)
    if (F.be->begin) F.be->begin(cb);
    VkImageLayout dst_lay = VK_IMAGE_LAYOUT_GENERAL;
    if (F.be == &LSFG && L.chain) { lsfg_chain_prepare_input(L.chain, cb, count); dst_lay = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL; }
    if (wv) {   // the same rectangle as the blit (1:1, no flip), without the read in the image's format
        VkImageCopy c = {{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {cx, cy, 0}, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {0, 0, 0}, {(uint32_t)cw, (uint32_t)ch, 1}};
        vk.vkCmdCopyImage(cb, im->img, VK_IMAGE_LAYOUT_GENERAL, F.be->input(count), dst_lay, 1, &c);
    } else {
        VkImageBlit b = {{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{cx, cy, 0}, {cx + cw, cy + ch, 1}}, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{0, 0, 0}, {cw, ch, 1}}};
        vk.vkCmdBlitImage(cb, im->img, VK_IMAGE_LAYOUT_GENERAL, F.be->input(count), dst_lay, 1, &b, VK_FILTER_NEAREST);
    }
    ng = F.be->record(cb, k, count, warm, ng);   // the generated frames into F.out[0..ng): fewer when the backend could not record them
    vka_barrier(cb);   // the outputs for the presents after this
    vk.vkEndCommandBuffer(cb);
    VkPipelineStageFlags st = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    VkTimelineSemaphoreSubmitInfo ti = {VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, .waitSemaphoreValueCount = 1, .pWaitSemaphoreValues = &fence};
    VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .pNext = &ti, .waitSemaphoreCount = fence ? 1 : 0, .pWaitSemaphores = &V.tl, .pWaitDstStageMask = &st,
                       .commandBufferCount = 1, .pCommandBuffers = &cb};
    // The game frame done on the GPU before the queue lock is taken, as the present's own pre-wait (vka_present.c present_one): on Turnip/KGSL a submission that waits for
    // a timeline value still pending can block inside vkQueueSubmit with the lock held. The time is the game's GPU wait for the pacer (*wait_ns, present_main).
    // DM_VK_PRESENT_PREWAIT=0 turns this off too
    if (fence && !vka_hung() && FG_LIVE_I32(present_prewait, -1) != 0 && fence <= __atomic_load_n(&V.tl_queued, __ATOMIC_ACQUIRE)) {
        uint64_t t0 = now_ns(); VkResult vka_tl_wait(VkSemaphore s, uint64_t v, uint64_t timeout_ns); vka_tl_wait(V.tl, fence, vka_hang_ns()); *wait_ns = now_ns() - t0;
    }
    // A hang declared during that wait: no submit that waits for a value never signalled while holding the lock. The frame is dropped as a failed submit is
    if (vka_hung()) { vka_tex_drop(im); F.fr[k].submitted = 0; F.pacer.frame_count = count; F.pacer.warm_streak = 0; F.pacer.issued = 0; F.pacer.prev_ng = 0; return 0; }
    pthread_mutex_lock(&V.qmu); VkResult r = vk.vkQueueSubmit(V.q, 1, &si, F.fr[k].fence); pthread_mutex_unlock(&V.qmu);
    F.fr[k].submitted = r == VK_SUCCESS;   // teardown can release the held image without changing the fence
    F.fr[k].held = im;   // the window texture stays alive until this submission is done
    if (r == VK_ERROR_DEVICE_LOST) { vka_device_lost("a frame generation submission"); return 0; }
    if (r) {
        VRED("frame generation submission %d", r);
        // No work will signal the reset fence, fill this input or give the backend's images their first layout: all of it is made again at the next game frame
        teardown();
        if (++F.refused >= 3) { F.refused = 0; unavailable("%s", "the driver refused the work of generated frames three times in a row"); vka_fps_fg(-1, 1); }
        return 0;
    }
    F.refused = 0;
    { static int last, left; int d = FG_LIVE_I32(lsfg_dump, 0);   // (see fg_dump)
      if (d != last) { last = d; left = d > 0 ? d : 0; }
      if (left > 0 && ng) { left--; fg_dump(k, count, ng); } }
    for (size_t g = 0; g < ng; g++) gen[g] = F.out[g];
    F.pacer.prev_ng = ng;
    double interval = po.interval_s;
    if (ng) *hold = po.hold_s;
    int st2 = ng ? 1 : 2;
    static int was_capped;
    if (atomic_exchange(&g_state, st2) != st2 || (st2 == 2 && capped != was_capped)) {
        snprintf(why, sizeof why, "on, the display runs at %.0f Hz: no refresh left for a generated frame", rns ? 1e9 / (double)rns : 0.0);
        reason("%s", st2 == 1 ? "generating" : capped ? why : "on, waiting for a steady frame rate");
        static int ncap; if (st2 == 2 && capped && ncap++ < 4) VLOG("frame generation: not generating, %s (game frame period %.1f ms, measured %.1f ms)", why + 4, period * 1e3, F.pacer.smoothed_interval * 1e3);
        static int logged; if (st2 == 1 && !logged) { logged = 1; VLOG("frame generation: first %zu generated frame(s), game frame interval %.1f ms", ng, interval * 1e3); }
    }
    was_capped = st2 == 2 && capped;
    vka_fps_fg(st2, (int)ng + 1);
    return (int)ng;
}
#endif
