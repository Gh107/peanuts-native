// Pipelines of the Vulkan replay. The device has no extended dynamic state 3 and no shader objects (android/spike results), so a graphics pipeline is keyed on the state those
// would have made dynamic: attachment formats and sample count, blending and write masks per attachment, logic operation, polygon mode, depth clamp, alpha to coverage, the
// topology class and the depth convention (SpecId 0 on the last pre-raster stage), with vertex input in the key only on a device without VK_EXT_vertex_input_dynamic_state.
// Everything else is dynamic (EDS1 / EDS2): viewport and scissor (one of each), cull mode, front face, topology, depth and stencil tests, depth bias, rasterizer discard,
// primitive restart, blend constants. Pipelines and set layouts live as long as the process; the VkPipelineCache goes to the app's files (DM_TEMP, the game's own temp folder)
// so the next start builds from it. Layouts follow dmsh_abi_vk.h: set 0 the per-draw records of every stage (push descriptors when they fit), set 1 the pools (vka_tex_desc.c)
#include "vka.h"
#include "vka_hal.h"
#include "../../include/pn_gpu_hal.h"
#include "../../include/pn_pso.h"
#include "../../include/pn_vk_backend.h"
#include "../../include/pn_rt_env.h"
#include "../../include/pn_memory.h"   // the background work's hold (pn_mem_bg_*, crates/rt-memory trim.rs)
#include "vk_android.h"   // PEANUTS: startup pipeline prewarm
#include "vka_tf.h"
#include "vka_memu_abi.h"
#include "vka_gkey.h"
#include "vk_prewarm_seed.h"   // the profile's seed list (games/<id>/vk_prewarm.bin; games/game.py seed): dm_vk_prewarm_seed, dm_vk_prewarm_seed_len (0: none)
#include "../nvn/nvn_gpu.h"
#include "../nvn/dmsh_chain_vk.h"   // DMSH_VK_CHAIN: the translator's version, in the compile guard's stamp
#include <stdlib.h>
#include <string.h>
#include <stddef.h>
#include <stdio.h>
#include <unistd.h>
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define PSO_CFG_GET(field, def) ({ const struct PnEngineConfig *c_ = vka_rt_cfg(); c_ ? c_->pso.field : (def); })
#define PSO_LIVE_GET(field, def) ({ const struct PnLiveControls *l_ = vka_rt_live(); l_ ? atomic_load_explicit(&l_->field, memory_order_relaxed) : (def); })
#else
#define PSO_CFG_GET(field, def) (def)
#define PSO_LIVE_GET(field, def) (def)
#endif
enum {
    PSO_STR_TEMP,
    PSO_STR_HOME,
    PSO_STR_PCACHE,
    PSO_STR_PREWARM_FILE,
    PSO_STR_PREWARM,
    PSO_STR_PROFILE_PAIRS,
    PSO_STR_PROFILE_PROGRAMS,
    PSO_STR_PROFILE_MANIFEST,
};
static const char *pso_str(int which) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    switch (which) {
    case PSO_STR_TEMP: return vka_rt_str(PnConfigStrId_Temp);
    case PSO_STR_HOME: return vka_rt_str(PnConfigStrId_Home);
    case PSO_STR_PCACHE: return vka_rt_str(PnConfigStrId_Pcache);
    case PSO_STR_PREWARM_FILE: return vka_rt_str(PnConfigStrId_PrewarmFile);
    case PSO_STR_PREWARM: return vka_rt_str(PnConfigStrId_Prewarm);
    case PSO_STR_PROFILE_PAIRS: return vka_rt_str(PnConfigStrId_ProfilePairs);
    case PSO_STR_PROFILE_PROGRAMS: return vka_rt_str(PnConfigStrId_ProfilePrograms);
    case PSO_STR_PROFILE_MANIFEST: return vka_rt_str(PnConfigStrId_ProfileManifest);
    default: return NULL;
    }
#else
    (void)which;
    return NULL;
#endif
}
static int pso_prewarm_raw(int *explicit_set) {
    int is_set = pso_str(PSO_STR_PREWARM) != NULL || vka_rt_auto_key_set("DM_VK_PREWARM");
    if (explicit_set) *explicit_set = is_set;
    return PSO_CFG_GET(prewarm, -1);
}
// Suspend (gpb_drain, the app going to the background): the prewarm and optimizer threads stop between pipelines until the game submits again (vka_pso_pause(0) at the next
// submission), so a backgrounded app does not keep compiling on the CPU for minutes; the work done ahead also stops while the HAL's memory advice is critical (trim.rs)
void vka_pso_pause(int on) {
    pn_mem_bg_pause(on != 0);
    pn_guard_hold(on != 0);
    pn_compile_hold(on != 0);
}
static void pause_point(int spec) { while (pn_mem_bg_hold(spec, pn_hal_live_cache_trim())) usleep(100000); }   // spec: work done ahead (prewarm not counted at the start, optimizer, compute warm, prefetch)
// ---------- Layouts ----------
static VkShaderStageFlags stage_bit(int vks) {
    static const VkShaderStageFlags b[8] = {VK_SHADER_STAGE_VERTEX_BIT, VK_SHADER_STAGE_TESSELLATION_CONTROL_BIT, VK_SHADER_STAGE_TESSELLATION_EVALUATION_BIT,
                                            VK_SHADER_STAGE_GEOMETRY_BIT, VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_COMPUTE_BIT, VK_SHADER_STAGE_TASK_BIT_EXT, VK_SHADER_STAGE_MESH_BIT_EXT};
    return vks >= 0 && vks < 8 ? b[vks] : 0;
}
// The layout of a set of shaders (crates/rt-vk-backend/src/pipeline/layouts.rs), out->layout VK_NULL_HANDLE where there is none
_Static_assert(sizeof(PnVkbLayout) == sizeof(vka_layout) && offsetof(PnVkbLayout, push) == offsetof(vka_layout, push), "vka_layout as rt-vk-backend has it");
// crates/rt-pso/src/prewarm/record.rs, set_layout.rs and rt-vk-backend's pipeline modules have these values as numbers
_Static_assert(sizeof(vka_gkey) == sizeof(PnVkbKey) + sizeof(PnVkbKeyVertex) && offsetof(vka_gkey, vin_static) == sizeof(PnVkbKey), "a vka_gkey is those two");
_Static_assert(VK_PRIMITIVE_TOPOLOGY_PATCH_LIST == 10 && VK_POLYGON_MODE_POINT == 2 && VK_LOGIC_OP_SET == 15 && VK_BLEND_FACTOR_ONE_MINUS_SRC1_ALPHA == 18 && VK_BLEND_OP_MAX == 4
               && VKA_FS_RETYPE == 4, "Key::possible");
_Static_assert(VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER == 1 && VK_DESCRIPTOR_TYPE_STORAGE_IMAGE == 3 && VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER == 5 && VK_DESCRIPTOR_TYPE_STORAGE_BUFFER == 7
               && VKA_MEMU_ARENA_BINDING == 382 && VKA_MEMU_REC_BINDING == 383 && VKA_MEMU_PUSH_BYTES == 16 && VKA_GS_CLAIM_BINDING == DMSH_VK_STAGE_GS * DMSH_VK_STAGE_BINDINGS + DMSH_VK_STAGE_BINDINGS - 1
               && DMSH_VK_KIND_TEX_POOL == 18 && DMSH_VK_KIND_SAMP_POOL == 19 && VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR == 1, "set 0's bindings");
_Static_assert(VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO == 16 && VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO == 17 && VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO == 30
               && VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO == 32 && VK_INCOMPLETE == 5 && VK_ERROR_OUT_OF_HOST_MEMORY == -1 && VK_ERROR_UNKNOWN == -13 && VKA_NSTAGE == 8, "Vulkan's structures and results");
_Static_assert(DMSH_VK_SHARED_MAX == 32768, "module/subgroups.rs SHARED_MAX");
int vka_layout_of(vka_shader *const sh[VKA_NSTAGE], int compute, vka_layout *out) {
    PnVkbLayout *o = (PnVkbLayout *)out;
    const void *const *set = (const void *const *)sh;
    if (pn_vkb_layout_known(set, compute != 0, o)) return out->layout != VK_NULL_HANDLE;
    vka_tex_bindless_ready();   // the layout holds the pool's sets: made first (vka_tex.c)
    PnLayoutShader all[VKA_NSTAGE];
    uint32_t n = 0;
    for (int st = 0; st < VKA_NSTAGE; st++) {
        const vka_shader *s = sh[st];
        if (!s || (st == 5) != (compute != 0)) continue;
        all[n++] = (PnLayoutShader){.binds = s->b, .bind_count = s->e->bind_count, .stage_bit = stage_bit(s->e->stage), .atomics = s->tbuf_ssbo_mask,
                                    .atomics_stage = s->tbuf_stage ? s->tbuf_stage : s->e->stage, .mesh_form = s->memu, .claims = s->gs_fx > 0};
    }
    const PnBackendDefaults *def = vka_hal_defaults();
    PnVkbLayoutDevice d = {
        .device = V.dev, .create_set = (void *)vk.vkCreateDescriptorSetLayout, .create_layout = (void *)vk.vkCreatePipelineLayout,
        .pool = (uint64_t)vka_bindless_layout(), .report = (uint64_t)vka_pfb_layout(), .push_most = V.push_desc ? V.max_push : 0, .push = PSO_LIVE_GET(push_desc, -1),
        .push_broken = def->push_desc_force_off, .push_profile_off = DM_GAME_PUSH_DESC_QCOM_OLD_OFF && def->push_desc_profile_off, .repeat = (uint32_t)vka_red_repeat(),
    };
    pn_vkb_layout_make(set, compute != 0, all, n, &d, o);
    return out->layout != VK_NULL_HANDLE;
}
// ---------- The pipeline cache ----------
// The file, its stamp and the saves are crates/rt-vk-backend/src/pipeline/cache.rs
static VkPipelineCache g_pc;
static char g_pw_path[1100];
static int sw_on(void);
static void parts_open(void);
static void pw_path(char *out, size_t n) {
    const char *pf = pso_str(PSO_STR_PREWARM_FILE), *e = pso_str(PSO_STR_PCACHE);
    const char *t = pso_str(PSO_STR_TEMP), *home = pso_str(PSO_STR_HOME);
    if (pf && *pf) snprintf(out, n, "%s", pf);
    else if (e && *e && strcmp(e, "0")) snprintf(out, n, "%s.keys", e);
    else if ((t && *t) || (home && *home)) snprintf(out, n, "%s/vk_pipelines.keys", t && *t ? t : home);
}
void crash_set_compile_note(void (*fn)(int sig, uint64_t pc, uint64_t lr));
void crash_set_wait_dump(void (*fn)(void));
static uint64_t cache_now(void) { return now_ns(); }
static void cache_thread(const char *name) { vka_fp_host(name); }
static uint32_t cache_list_keep(void) { return PSO_LIVE_GET(prewarm_keep, 16384u); }
static void pipelines_open(void);
static void pc_open_once(void) {
    pipelines_open();
    const char *e = pso_str(PSO_STR_PCACHE), *t = pso_str(PSO_STR_TEMP), *home = pso_str(PSO_STR_HOME);
    PnVkbCacheHost h = {
        .device = V.dev, .create = (void *)vk.vkCreatePipelineCache, .data = (void *)vk.vkGetPipelineCacheData, .merge = (void *)vk.vkMergePipelineCaches,
        .destroy = (void *)vk.vkDestroyPipelineCache, .vendor = V.props.vendorID, .device_id = V.props.deviceID,
        .file = e, .folder = t && *t ? t : home, .driver = vka_driver_tag(), .generation = VKA_PCACHE_GEN, .off = PSO_CFG_GET(pcache_disabled, false) || (e && !strcmp(e, "0")),
        .guest_fp = vka_fp_guest() != 0, .keep = PSO_CFG_GET(pcache_keep_pct, 50), .made = pn_vkb_pipelines_made(), .library = vka_shader_lib_id,
        .list_keep = cache_list_keep, .now = cache_now, .thread = cache_thread,
    };
    memcpy(h.uuid, V.props.pipelineCacheUUID, sizeof h.uuid);
    pn_vkb_cache_open(&h);
    // The prewarm list (pw_*): the pipeline keys of earlier runs, whatever the driver (a key names shaders and state, not driver code). DM_VK_PREWARM_FILE overrides
    pw_path(g_pw_path, sizeof g_pw_path);   // PEANUTS: share cache key path selection
    PnCompileDriver cd = {.name = V.props.deviceName, .chain = DMSH_VK_CHAIN, .uuid = V.props.pipelineCacheUUID, .library = vka_shader_lib_id(), .vendor = V.props.vendorID,
        .device = V.props.deviceID, .version = V.props.driverVersion, .entry = (const void *)vk.vkGetDeviceProcAddr(V.dev, "vkCreateGraphicsPipelines")};   // entry: the driver's own, the table may hold a wrapper of ours
    pn_compile_open(pn_vkb_cache_path(), PSO_CFG_GET(pso_prep_guard, true), &cd);   // before any thread compiles
    crash_set_compile_note(pn_compile_crashed);
    crash_set_wait_dump(pn_vkb_builds_dump);
    if (pn_guard_open(t, home, V.props.vendorID, V.props.deviceID, V.props.driverVersion, vka_driver_tag(), PSO_CFG_GET(adapt, 0))) VRED("%s", pn_guard_line());
    size_t n = 0;
    g_pc = (VkPipelineCache)pn_vkb_cache_read(&n);
    parts_open();
    sw_on();
    PnPrewarmHost ph = {
        .list = g_pw_path, .driver = vka_driver_tag(), .seed = dm_vk_prewarm_seed, .seed_len = dm_vk_prewarm_seed_len, .use_seed = PSO_CFG_GET(prewarm_seed, true),
        .library = pn_vkb_cache_library(), .static_input = !V.vin_dyn, .mesh_compute = V.memu != 0, .repeat = (uint32_t)vka_red_repeat(),
    };
    pn_prewarm_open(&ph);
    pn_vkb_cache_start();
    pn_vkb_ahead_start(!n && g_pc && *pn_vkb_cache_path());
}
static void pc_open(void) {   // (the prewarm threads it starts call it too: they wait for it)
    static pthread_once_t once = PTHREAD_ONCE_INIT;
    vka_shader_lib_id();   // loaded before, not within: DM_VK_SHLIB_CHECK=1 makes pipelines as it loads, which come back here
    pthread_once(&once, pc_open_once);
}
static void pc_ready(void) {   // the same for every draw
    static _Atomic int open;
    if (atomic_load_explicit(&open, memory_order_acquire)) return;
    pc_open();
    atomic_store_explicit(&open, 1, memory_order_release);
}
// Save cache and prewarm list after DM_VK_PCACHE_SAVE_S (default 20 s; a large cache with few new pipelines after DM_VK_PCACHE_SAVE_BIG_S, default 150 s) on the saver thread;
// force=1 saves synchronously now (at suspend and at the end of the run); force=2 after a slow pipeline (> 1 s): 3 s after the last save, or after the gap a long write leaves
void vka_pso_save(int force) { pn_vkb_cache_save(force, (int)PSO_LIVE_GET(pcache_save_s, 20u), (int)PSO_LIVE_GET(pcache_save_big_s, 150u)); }
// PEANUTS: the Android front end calls this after the profile and pack are loaded, before entering guest code.
void vka_pso_prepare_launch(void) {
    pn_vkb_start_preparing(true);
    vka_rt_config_init((uint32_t)DM_GAME_BASELINE, 0);
    int prewarm_set = 0;
    int prewarm_raw = pso_prewarm_raw(&prewarm_set);
    int seed = dm_vk_prewarm_seed_len && PSO_CFG_GET(prewarm_seed, true);
    int sw = sw_on();   // PEANUTS: Smoother next start (learning on): a start without the profile's seed, and one on a driver that does not prewarm, waits too
    if ((seed || sw) && (!prewarm_set || prewarm_raw > 0) && !PSO_CFG_GET(glslc_capture, false)   // PEANUTS: sw
        && vka_init() && (vka_hal_defaults()->prewarm_startup || prewarm_set || sw)) {   // PEANUTS: sw
        pn_vkb_ahead_awaited(seed);
        pc_open();
        int64_t keys = pn_vkb_ahead_wait();
        if (keys >= 0) {
            vka_pso_save(1);
            VLOG("startup prewarm complete: %u keys processed before guest entry", (unsigned)keys);
        }
    }
    if (!PSO_CFG_GET(glslc_capture, false)
        && vka_init()) {
        pc_open();
        pn_vkb_programs_prepare();
    }
    pn_vkb_start_preparing(false);
    if (V.astc_4x4 && vka_hal_bcn_astc()) pn_vkb_astc_prewarm();
}
VkPipelineCache vka_pso_cache(void) {
    pc_open();
    return g_pc;
}
void vka_pso_cache_note_made(uint64_t build_ns) {
    pn_vkb_pipelines_note();
    if (build_ns > 1000000000ull) vka_pso_save(2);
}
// the launcher's Play anyway on the Preparing shaders screen: what is prepared so far is kept, the rest is prepared at the next start
void nxhost_prewarm_skip(void) {
    pn_vkb_start_skip();
}
int64_t nxhost_prewarm_progress(void) { return pn_vkb_start_progress(); }
static PnVkbPipelineCounts counts(void) {
    PnVkbPipelineCounts c;
    pn_vkb_pipeline_counts(&c);
    return c;
}
void gpb_pso_line(char *out, size_t n) {
    if (!n) return;
    PnVkbPipelineCounts c = counts();
    int k = snprintf(out, n, "%llu graphics + %llu compute pipelines (%llu failed, %llu compute (program, layout) pairs not made for shared memory, %llu on the frame path), %llu set layouts, %.0f ms creating", (unsigned long long)c.graphics, (unsigned long long)c.compute,
                     (unsigned long long)c.failed, (unsigned long long)c.too_large, (unsigned long long)c.frame, (unsigned long long)pn_vkb_layouts(), c.create_ns / 1e6);
    if (V.gpl && k > 0 && (size_t)k + 3 < n) { memcpy(out + k, "; ", 3); pn_vkb_parts_line(out + k + 2, n - (size_t)k - 2); }
    size_t o = strlen(out); char a[960]; pn_vkb_async_line(a, sizeof a);   // 960, was 200: the line was cut before the counts of the draws not skipped (vka_gfx_pipeline_now)
    if (a[0] && o + 2 < n) snprintf(out + o, n - o, "; %s", a);
    pn_pso_relay_line(out + strlen(out), n - strlen(out));
    // PEANUTS: the prefetch and the frame path's links on a line of their own, when they changed (the line above is already cut by some callers)
    // PEANUTS: 1024, was 520: the misses by part and by list, the state fills (2026-12-06)
    { static char last[1024]; char b[1024]; pn_vkb_programs_line(b, sizeof b); if (b[0] && strcmp(b, last)) { memcpy(last, b, sizeof last); VLOG("%s", b); } }
}
// The long-frame log's counters (nvn_present.c), cumulative: pipelines made on the frame path and their time, not the background's, the prewarm's or shader modules
void gpb_create_stats(uint64_t *lib, uint64_t *pso) { if (lib) *lib = 0; if (pso) *pso = counts().frame; }
void gpb_create_ns(uint64_t *lib_ns, uint64_t *pso_ns) { if (lib_ns) *lib_ns = 0; if (pso_ns) *pso_ns = counts().frame_ns; }
// "draws with a hybrid pipeline" of the [longframe] line: on Android, draws recorded with a fast-linked GPL pipeline (before its optimized one took its place); made = pipelines
// linked. (The Mac's hybrid pipelines are its pulling stand-ins; this stub returned 0 on Android until 2026-11-03, whatever GPL did)
void gpb_hybrid_stats(uint64_t *draws, uint64_t *made, uint64_t *none) { if (draws) *draws = counts().linked_draws; if (made) *made = counts().linked; if (none) *none = 0; }
// Pipeline-side attribution for the [longframe] line (vka_extra.c): the saver's time, the frame path's waits for a prewarm thread making the same pipeline
void vka_pso_waits(uint64_t *save_ns, uint64_t *pw_wait_ns) { if (save_ns) *save_ns = pn_vkb_cache_save_ns(); if (pw_wait_ns) *pw_wait_ns = counts().waited_ns; }
// ---------- Graphics pipelines ----------
// Every pipeline is asked for in crates/rt-vk-backend/src/pipeline/table.rs, made in make.rs and, in the background, by the threads of workers.rs
#define SHADER_AT(f, g) (offsetof(PnVkbPipelineShader, f) == offsetof(vka_shader, g))
_Static_assert(SHADER_AT(shader, key) && SHADER_AT(modules, modules) && SHADER_AT(atomics, tbuf_ssbo_mask) && SHADER_AT(claims, gs_fx), "PnVkbPipelineShader is the first part of a vka_shader");
#undef SHADER_AT
static bool classic_pass(const uint32_t *colors, uint32_t n, uint32_t depth, uint32_t stencil, uint32_t samples, uint64_t *pass) {
    if (!vka_classic_rp()) return false;
    *pass = (uint64_t)vka_rp_compat((const VkFormat *)colors, n, (VkFormat)depth, (VkFormat)stencil, samples);
    return true;
}
static void pool_layouts(uint64_t *pool, uint64_t *report) {
    *pool = (uint64_t)vka_bindless_layout();
    *report = (uint64_t)vka_pfb_layout();
}
static const PnLiveControls *live_now(void) { return vka_rt_live(); }
// The background compiles' gate (crates/rt-vk-backend/src/pipeline/gate.rs)
int plat_maps_count(int *max);
static void gate_look(PnVkbGateNow *o) {
    o->maps = plat_maps_count(&o->maps_most);
    o->available_mb = vka_hal_mem_avail_mb();
    o->slots = PSO_LIVE_GET(pso_slots, -1);
    o->set = o->slots >= 0 || vka_rt_auto_key_set("DM_VK_PSO_SLOTS");
    o->single = vka_hal_defaults()->pso_single_slot;
}
static void gate_pause(bool ahead) { pause_point(ahead); }
static bool dispatch_left(uint64_t key) { return vka_is_ndve_key(key) != 0; }
static int capture_layout(const PnVkbPipelineShader *shader, vka_tf_layout *layout) {
    const vka_shader *s = (const vka_shader *)shader;
    return !vka_tf_is_variant(s) ? 0 : vka_tf_layout_of(s, layout) ? 1 : -1;
}
// What the pipelines made ahead take of the replay (crates/rt-vk-backend/src/pipeline/prewarm.rs)
static void ahead_look(PnVkbAheadNow *o) {
    int set = 0;
    pso_prewarm_raw(&set);
    *o = (PnVkbAheadNow){.set = set != 0, .most_set = pn_env_get("DM_VK_PREWARM_MAX") != NULL, .total_mb = pn_mem_total_mb_cached()};
}
static const PnVkbPipelineShader *ahead_shader(uint64_t key) { return (const PnVkbPipelineShader *)vka_shader_by_key(key); }
static const PnVkbPipelineShader *ahead_variant(const PnVkbPipelineShader *s, const vka_tf_layout *layout) { return (const PnVkbPipelineShader *)vka_tf_learned((vka_shader *)s, layout); }
static bool ahead_layout(const PnVkbPipelineShader *const *sh, bool compute, PnVkbLayout *out) { return vka_layout_of((vka_shader *const *)sh, compute, (vka_layout *)out) != 0; }
static bool ahead_mesh_form(uint64_t key) { return vka_shader_memu_key(key) != 0; }
static bool ahead_feeds(const PnVkbPipelineShader *vertex, const PnVkbPipelineShader *pixel) {
    vka_shader *v = (vka_shader *)vertex;
    return v->memu != 2 || vka_memu_vs_feeds(v, (vka_shader *)pixel);
}
static int ahead_compute_shaders(uint64_t *keys, int most) { return vka_shader_lib_stage_keys(DMSH_VK_STAGE_CS, keys, most); }
static void pipelines_open(void) {
#define ENTRY(f) (void *const *)&vk.f
    PnVkbPipelineHost h = {
        .device = V.dev, .physical = V.pd, .create_graphics = ENTRY(vkCreateGraphicsPipelines), .create_compute = ENTRY(vkCreateComputePipelines),
        .destroy = ENTRY(vkDestroyPipeline), .create_layout = ENTRY(vkCreatePipelineLayout), .destroy_layout = ENTRY(vkDestroyPipelineLayout),
        .format_properties = ENTRY(vkGetPhysicalDeviceFormatProperties), .parts = V.gpl, .cache_control = V.cache_ctl, .depth_clamp = V.depth_clamp, .feedback_loop = V.fb_loop,
        .shared_memory = V.props.limits.maxComputeSharedMemorySize, .repeat = (uint32_t)vka_red_repeat(), .cfg = vka_rt_cfg, .live = live_now, .defaults = vka_hal_defaults,
        .now = cache_now, .gate = {.look = gate_look, .pause = gate_pause}, .available_mb = vka_hal_mem_avail_mb,
        .thread = cache_thread, .left = dispatch_left, .capture = capture_layout,
        .classic_pass = classic_pass, .pool_layouts = pool_layouts,
        .ahead = {.look = ahead_look, .shader = ahead_shader, .variant = ahead_variant, .layout = ahead_layout, .mesh_form = ahead_mesh_form, .feeds = ahead_feeds,
                  .compute_shaders = ahead_compute_shaders, .captures = V.xfb != 0, .mesh_compute = V.memu != 0, .static_input = !V.vin_dyn},
    };
#undef ENTRY
    pn_vkb_pipelines_open(&h);
}
static int sw_on(void) { return pn_prewarm_learning(PSO_CFG_GET(shaderwatch, false)); }
// The switch turned while the game runs (Bridge.shaderWatchLearn). What this start made ahead was the start's: the next start follows it
void vka_pso_watch_learn(int on) {
    sw_on();   // (the environment's value read first, so this one wins)
    pn_prewarm_learn(on != 0);
}
// The numbers of the quick menu's Peanuts tab (dev.peanuts.shaders.HostWatch through Bridge.shaderWatch, engine/peanuts/peanuts_shaderwatch.c)
void vka_pso_watch(int out[5]) { pn_vkb_ahead_watch(out); }
int vka_pso_last_pending(void) { return pn_vkb_pending(); }
// (a draw may also be skipped for a pipeline a prewarm thread is making, which is in no queue: counted as one while those threads run, so the notice stays up)
int vka_pso_waiting(void) { int d = pn_vkb_missing(); return d + (!d && pn_vkb_ahead_running()); }
// Shader parts compiled before a draw needs them: the profile's programs behind "Preparing shaders", those the game sets on a background thread (crates/rt-vk-backend/src/pipeline/
// programs.rs, prepare.rs, parts_cache.rs)
static bool parts_all(void) { return PSO_CFG_GET(pso_prep, 1) >= 2 || pn_mem_total_mb_cached() >= 10000; }
static bool parts_classic(void) { return vka_classic_rp() != 0; }
static bool parts_depth_zero(void) { return vka_depth_zero() != 0; }
static bool parts_shaders(const uint8_t (*keys)[8], uint32_t n, const PnVkbPipelineShader **out) { return vka_shaders_by_keys(keys, n, (vka_shader **)out) != 0; }
static bool parts_hot(void) { return vka_hal_live_thermal() >= VKA_THERMAL_HOT; }
static void parts_open(void) {
    const char *keep = pn_env_get("DM_VK_PSO_PARTS_KEEP_MB"), *reclaim = pn_env_get("DM_VK_PSO_PARTS_RECLAIM"), *floor = pn_env_get("DM_VK_PSO_SKIP_MIN_AVAIL_MB");
    unsigned long long skip_floor = floor ? strtoull(floor, NULL, 10) : 0;
    PnVkbProgramsHost h = {
        .pairs = pso_str(PSO_STR_PROFILE_PAIRS), .programs = pso_str(PSO_STR_PROFILE_PROGRAMS), .played = pso_str(PSO_STR_PROFILE_MANIFEST), .list = g_pw_path,
        .seed = dm_vk_prewarm_seed, .seed_len = dm_vk_prewarm_seed_len, .depth_mode = DM_GAME_DEPTH_MODE, .total_mb = pn_mem_total_mb_cached(),
        .panvk = vka_hal_backend() == VKA_BACKEND_MALI_PANVK, .all = parts_all(), .keep_set = keep && *keep, .prefetch_set = pn_env_get("DM_VK_PSO_PREFETCH") != NULL,
        .threads_set = pn_env_get("DM_VK_PSO_PREP_THREADS") != NULL, .reclaim = !reclaim || atoi(reclaim), .skip_floor_mb = skip_floor ? skip_floor : 2560,
        .classic = parts_classic, .depth_zero = parts_depth_zero, .shaders = parts_shaders, .hot = parts_hot,
    };
    pn_vkb_programs_open(&h);
}
static bool parts_ready(void) {
    if (!V.dev) return false;   // (a program set before the device is there)
    pc_open();
    return true;
}
// From the game's threads (nvnProgramSetShaders): the program's stage keys, as made there
void vka_pso_prefetch(const uint8_t md[6][8], unsigned n) {
    if (n && n <= 6 && parts_all()) pn_vkb_program_set(md, n, parts_ready);
}
// for the [longframe] line (vka_perf.c gpb_frame_extra), cumulative: the frame path's waits for kept-result draws' pipelines (vka_gfx_pipeline_now), the draws and
// dispatches skipped for a pipeline not made yet, and the pipeline states the frame path filled (with the shader modules made again)
void vka_pso_frame_waits(uint64_t *kept_ns, uint64_t *skips, uint64_t *fill_ns) {
    PnVkbPipelineCounts c = counts();
    if (kept_ns) *kept_ns = c.kept_ns;
    if (skips) *skips = c.skipped;
    if (fill_ns) *fill_ns = c.described_ns;
}
VkPipeline vka_gfx_pipeline(vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k) {
    pc_ready();
    return (VkPipeline)pn_vkb_draw_pipeline((const PnVkbPipelineShader *const *)sh, (const PnVkbLayout *)lay, k);
}
VkPipeline vka_gfx_pipeline_now(vka_shader *const sh[VKA_NSTAGE], int why, long long count, uint32_t w, uint32_t h) {
    return (VkPipeline)pn_vkb_draw_pipeline_now((const PnVkbPipelineShader *const *)sh, why, count, w, h);
}
// ---------- Compute pipelines ----------
static VkPipeline cs_pipeline(const vka_shader *cs, const vka_layout *lay, const uint64_t masks[5], bool frame, bool may_skip) {
    pc_ready();
    return (VkPipeline)pn_vkb_dispatch_pipeline((const PnVkbPipelineShader *)cs, (const PnVkbLayout *)lay, masks, frame, may_skip);
}
VkPipeline vka_cs_pipeline(vka_shader *cs, const vka_layout *lay) {
    static const uint64_t none[5];
    return cs_pipeline(cs, lay, none, false, false);
}
VkPipeline vka_cs_pipeline_frame(vka_shader *cs, const vka_layout *lay, bool may_skip) { return vka_cs_pipeline_img(cs, lay, may_skip, 0, 0, 0, 0, 0); }
VkPipeline vka_cs_pipeline_img(vka_shader *cs, const vka_layout *lay, bool may_skip, uint64_t umask, uint64_t smask, uint64_t fmask, uint64_t h4mask, uint64_t h2mask) {
    uint64_t masks[5] = {umask, smask, fmask, h4mask, h2mask};
    return cs_pipeline(cs, lay, masks, true, may_skip);
}
