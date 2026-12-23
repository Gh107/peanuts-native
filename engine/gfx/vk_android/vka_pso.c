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
#include "vka_pwquiesce.h"  // pause detached vk-prewarm workers during pp_prepare so shader modules can be dropped safely
#include "vk_prewarm_seed.h"   // the profile's seed list (games/<id>/vk_prewarm.bin; games/game.py seed): dm_vk_prewarm_seed, dm_vk_prewarm_seed_len (0: none)
#include "../nvn/nvn_gpu.h"
#include "../nvn/dmsh_chain_vk.h"   // DMSH_VK_CHAIN: the translator's version, in the compile guard's stamp
#include <stdlib.h>
#include <string.h>
#include <stddef.h>
#include <stdio.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/resource.h>
#include <errno.h>
#include <time.h>
#include <dirent.h>
#if defined(__BIONIC__) || defined(__GLIBC__)
#include <malloc.h>
#endif
extern void vka_shader_pp_pin(vka_shader *s);
extern void vka_shader_pp_unpin(vka_shader *s);
extern void vka_shader_pp_allow_drop(int allow);
extern void vka_shader_lib_advise_drop(void);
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
static int pso_prewarm_threads(int *explicit_set) {
    int is_set = 0;
    int v = pso_prewarm_raw(&is_set);
    if (explicit_set) *explicit_set = is_set;
    return (int)pn_guard_prewarm_pick(v, is_set, vka_hal_defaults()->prewarm_threads);
}
static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;
// Suspend (gpb_drain, the app going to the background): the prewarm and optimizer threads stop between pipelines until the game submits again (vka_pso_pause(0) at the next
// submission), so a backgrounded app does not keep compiling on the CPU for minutes; the work done ahead also stops while the HAL's memory advice is critical (trim.rs)
void vka_pso_pause(int on) {
    pn_mem_bg_pause(on != 0);
    pn_guard_hold(on != 0);
    pn_compile_hold(on != 0);
}
static void pause_point(int spec) { while (pn_mem_bg_hold(spec, pn_hal_live_cache_trim())) usleep(100000); }   // spec: work done ahead (prewarm not counted at the start, optimizer, compute warm, prefetch)
// The keys' hash, 8 bytes a step: the draw path hashes a pipeline key (about 1 KB) per draw, and FNV a byte at a time took 1 us of it on the Adreno 840 phone's cores
static inline uint64_t fnv(const void *p, size_t n, uint64_t h) {
    const uint8_t *b = p;
    size_t i = 0;
    for (; i + 8 <= n; i += 8) {
        uint64_t w;
        memcpy(&w, b + i, 8);
        h = (h ^ w) * 0x9E3779B97F4A7C15ull;
        h ^= h >> 29;
    }
    for (; i < n; i++) h = (h ^ b[i]) * 1099511628211ull;
    return h ^ (h >> 32);
}
// A small map from a byte key to a value (layouts, pipelines): open addressing on the key's hash, keys copied
typedef struct { uint64_t h; void *key; void *val; } ment;
typedef struct { ment *e; size_t cap, n, klen; } kmap;
static void *km_get(kmap *m, const void *key, uint64_t h) {
    if (!m->cap) return NULL;
    for (size_t i = h & (m->cap - 1);; i = (i + 1) & (m->cap - 1)) { if (!m->e[i].key) return NULL; if (m->e[i].h == h && !memcmp(m->e[i].key, key, m->klen)) return m->e[i].val; }
}
static void km_put(kmap *m, const void *key, uint64_t h, void *val) {
    if (2 * (m->n + 1) > m->cap) {
        size_t nc = m->cap ? 2 * m->cap : 256; ment *n = calloc(nc, sizeof *n);
        for (size_t i = 0; i < m->cap; i++) if (m->e[i].key) { size_t j = m->e[i].h & (nc - 1); while (n[j].key) j = (j + 1) & (nc - 1); n[j] = m->e[i]; }
        free(m->e); m->e = n; m->cap = nc;
    }
    size_t j = h & (m->cap - 1); while (m->e[j].key) j = (j + 1) & (m->cap - 1);
    void *k = malloc(m->klen); memcpy(k, key, m->klen);
    m->e[j] = (ment){h, k, val}; m->n++;
}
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
static _Atomic uint64_t g_hy_draws, g_pw_wait_ns;
// startup pipeline prewarm and its progress counters.
static void pw_start(int wait);
static void cw_start(void);   // PEANUTS: the compute warm-up (cw_main)
static void pcl_open(void); static void pcl_save(int force); static void pcl_fold(void); static void pcl_maybe_reclaim(uint64_t now); static void pp_prepare(void); static _Atomic int g_pcl_due;   // PEANUTS: the shader parts' cache and the preparing step (below)
static int g_pw_startup;
static _Atomic int g_pw_start_total = -1;   // -1 before the startup phase is decided
static _Atomic uint32_t g_pw_processed;
static pthread_t g_pw_workers[4];
static int g_pw_threads;
static _Atomic int g_pp_skip;   // Play anyway (nxhost_prewarm_skip): the startup prewarm and the preparing step stop where they are
static _Atomic int g_pp_skipped;
static _Atomic uint64_t g_pg_floor;
static _Atomic uint64_t g_pg_skip_floor = 2560;
static _Atomic int g_pw_running;   // prewarm threads not yet returned (paused via g_pw_quiesce during pp_prepare so shader modules can be dropped)
static _Atomic int g_pp_busy;   // vka_pso_prepare_launch is running pp_prepare (cw_main waits for it before using shader modules)
static vka_pwq g_pw_quiesce = VKA_PWQ_INIT;   // pauses detached pw_main workers during pp_prepare
// Smoother next start, learning on (crates/rt-pso/src/prewarm): the records the start makes first and waits for
static int g_pw_seeded;   // the profile ships a seed (vka_pso_prepare_launch)
static _Atomic int g_sw_wait; static uint32_t g_sw_hot_n; static _Atomic uint32_t g_sw_hot_done, g_sw_spared; static int g_sw_only;
static _Atomic int g_pw_counting;   // the prewarm threads count into g_pw_processed: only while the start waits for them (pp_prepare counts its own there after)
static __thread uint64_t t_sw_h;   // the record a prewarm thread is making (gfx_obtain / cs_obtain keep it in the entry for sw_used)
static const size_t PL_MAX_BYTES = (size_t)1024u << 20;
struct gval; static int sw_on(void); static void sw_wait_hot(void); static void sw_used(struct gval *g); static void *pl_slurp(const char *path, size_t *n, size_t limit);
static pthread_mutex_t g_pw_start_mu = PTHREAD_MUTEX_INITIALIZER;
static void pw_path(char *out, size_t n) {
    const char *pf = pso_str(PSO_STR_PREWARM_FILE), *e = pso_str(PSO_STR_PCACHE);
    const char *t = pso_str(PSO_STR_TEMP), *home = pso_str(PSO_STR_HOME);
    if (pf && *pf) snprintf(out, n, "%s", pf);
    else if (e && *e && strcmp(e, "0")) snprintf(out, n, "%s.keys", e);
    else if ((t && *t) || (home && *home)) snprintf(out, n, "%s/vk_pipelines.keys", t && *t ? t : home);
}
void crash_set_compile_note(void (*fn)(int sig, uint64_t pc, uint64_t lr));
void crash_set_wait_dump(void (*fn)(void));
static int cache_matches(const void *header, size_t bytes) {
    return pn_pso_cache_matches(header, bytes, V.props.vendorID, V.props.deviceID, V.props.pipelineCacheUUID);
}
static uint64_t cache_now(void) { return now_ns(); }
static void cache_thread(const char *name) { vka_fp_host(name); }
static bool cache_lists_due(void) { return atomic_load(&g_pcl_due) || pn_prewarm_due(); }   // the shader parts' cache has something to save, or Smoother next start
static int cache_save_lists(bool all) {
    int keys = pn_prewarm_save(PSO_LIVE_GET(prewarm_keep, 16384u), pn_vkb_cache_library());
    int due = atomic_exchange(&g_pcl_due, 0);
    pcl_save(all || due);   // the learned programs; the shader parts' cache when due
    return keys;
}
static void pcl_save_all(void) { pcl_save(1); }
static void pipelines_open(void);
static void pc_open_once(void) {
    pipelines_open();
    const char *e = pso_str(PSO_STR_PCACHE), *t = pso_str(PSO_STR_TEMP), *home = pso_str(PSO_STR_HOME);
    PnVkbCacheHost h = {
        .device = V.dev, .create = (void *)vk.vkCreatePipelineCache, .data = (void *)vk.vkGetPipelineCacheData, .vendor = V.props.vendorID, .device_id = V.props.deviceID,
        .file = e, .folder = t && *t ? t : home, .driver = vka_driver_tag(), .generation = VKA_PCACHE_GEN, .off = PSO_CFG_GET(pcache_disabled, false) || (e && !strcmp(e, "0")),
        .guest_fp = vka_fp_guest() != 0, .keep = PSO_CFG_GET(pcache_keep_pct, 50), .made = pn_vkb_pipelines_made(), .library = vka_shader_lib_id, .shaders = vka_shader_made,
        .save_lists = cache_save_lists, .lists_due = cache_lists_due, .between = pcl_maybe_reclaim, .now = cache_now, .thread = cache_thread,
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
    pcl_open();
    sw_on();
    PnPrewarmHost ph = {
        .list = g_pw_path, .driver = vka_driver_tag(), .seed = dm_vk_prewarm_seed, .seed_len = dm_vk_prewarm_seed_len, .use_seed = PSO_CFG_GET(prewarm_seed, true),
        .library = pn_vkb_cache_library(), .static_input = !V.vin_dyn, .mesh_compute = V.memu != 0, .repeat = (uint32_t)vka_red_repeat(),
    };
    pn_prewarm_open(&ph);
    pn_vkb_cache_start();
    pw_start(g_pw_startup && g_pw_seeded && !n && g_pc && *pn_vkb_cache_path());   // wait only for a cold cache that can be saved, and for the whole list only with the profile's seed (learning alone waits for what the game used: thousands of records on a cold cache are minutes)
    pn_prewarm_ready();
    cw_start();
}
static void pc_open(void) {   // (the prewarm threads it starts call it too: they wait for it)
    static pthread_once_t once = PTHREAD_ONCE_INIT;
    vka_shader_lib_id();   // loaded before, not within: DM_VK_SHLIB_CHECK=1 makes pipelines as it loads, which come back here
    pthread_once(&once, pc_open_once);
}
// Save cache and prewarm list after DM_VK_PCACHE_SAVE_S (default 20 s; a large cache with few new pipelines after DM_VK_PCACHE_SAVE_BIG_S, default 150 s) on the saver thread;
// force=1 saves synchronously now (at suspend and at the end of the run); force=2 schedules within 3 s after a slow pipeline (> 1 s)
void vka_pso_save(int force) { pn_vkb_cache_save(force, (int)PSO_LIVE_GET(pcache_save_s, 20u), (int)PSO_LIVE_GET(pcache_save_big_s, 150u)); }
// PEANUTS: the Android front end calls this after the profile and pack are loaded, before entering guest code.
static _Atomic int g_pp_done, g_pf_busy;
void vka_pso_prepare_launch(void) {
    atomic_store(&g_pp_busy, 1);   // PEANUTS: keep cw_main idle until pp_prepare (and vka_shader_drop_modules) finishes
    vka_rt_config_init((uint32_t)DM_GAME_BASELINE, 0);
    int prewarm_set = 0;
    int prewarm_raw = pso_prewarm_raw(&prewarm_set);
    int seed = dm_vk_prewarm_seed_len && PSO_CFG_GET(prewarm_seed, true);
    int sw = sw_on();   // PEANUTS: Smoother next start (learning on): a start without the profile's seed, and one on a driver that does not prewarm, waits too
    if ((seed || sw) && (!prewarm_set || prewarm_raw > 0) && !PSO_CFG_GET(glslc_capture, false)   // PEANUTS: sw
        && vka_init() && (vka_hal_defaults()->prewarm_startup || prewarm_set || sw)) {   // PEANUTS: sw
        g_pw_startup = 1;
        g_pw_seeded = seed;
        pc_open();    // the workers use the same once too, so join only after it returns
        if (atomic_load(&g_pw_start_total) > 0) {
            if (g_sw_wait) sw_wait_hot(); else   // the pipelines the runs before used only; the rest of the list goes on in the background
            for (int i = 0; i < g_pw_threads; i++) pthread_join(g_pw_workers[i], NULL);
            atomic_store(&g_pw_counting, 0);   // what goes on in the background counts no more (pp_prepare's progress below is its own)
            vka_pso_save(1);
            VLOG("startup prewarm complete: %u keys processed before guest entry", (unsigned)atomic_load(&g_pw_processed));
        }
    }
    pp_prepare();   // PEANUTS: the shader parts of the profile's programs, before the game starts (below)
    pcl_fold();   // PEANUTS: then the in-game parts cache (below)
    atomic_store(&g_pp_busy, 0);   // PEANUTS
    atomic_store_explicit(&g_pp_done, 1, memory_order_release);
    atomic_store(&g_pw_start_total, 0);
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
    atomic_store(&g_pp_skip, 1);
    atomic_store(&g_pp_skipped, 1);
    uint64_t sf = atomic_load(&g_pg_skip_floor);
    if (!sf) sf = 2560;
    uint64_t cur = atomic_load(&g_pg_floor);
    while (cur < sf && !atomic_compare_exchange_weak(&g_pg_floor, &cur, sf)) {}
    vka_pwq_wake(&g_pw_quiesce);
}
int64_t nxhost_prewarm_progress(void) {
    int total = atomic_load(&g_pw_start_total);
    return total <= 0 ? total : ((int64_t)total << 32) | (atomic_load(&g_sw_wait) ? atomic_load(&g_sw_hot_done) : atomic_load(&g_pw_processed));   // g_sw_wait (Smoother next start)
}
void vka_gpl_line(char *out, size_t n);
void vka_pso_async_line(char *out, size_t n);
void vka_pso_prefetch_line(char *out, size_t n);
static PnVkbPipelineCounts counts(void) {
    PnVkbPipelineCounts c;
    pn_vkb_pipeline_counts(&c);
    return c;
}
static uint64_t fetches(void) {
    PnVkbPipelineCounts c = counts();
    return c.fetched + c.missed;
}
void gpb_pso_line(char *out, size_t n) {
    if (!n) return;
    PnVkbPipelineCounts c = counts();
    int k = snprintf(out, n, "%llu graphics + %llu compute pipelines (%llu failed, %llu compute (program, layout) pairs not made for shared memory, %llu on the frame path), %llu set layouts, %.0f ms creating", (unsigned long long)c.graphics, (unsigned long long)c.compute,
                     (unsigned long long)c.failed, (unsigned long long)c.too_large, (unsigned long long)c.frame, (unsigned long long)pn_vkb_layouts(), c.create_ns / 1e6);
    if (V.gpl && k > 0 && (size_t)k + 3 < n) { memcpy(out + k, "; ", 3); vka_gpl_line(out + k + 2, n - (size_t)k - 2); }
    size_t o = strlen(out); char a[960]; vka_pso_async_line(a, sizeof a);   // 960, was 200: the line was cut before the counts of the draws not skipped (vka_gfx_pipeline_now)
    if (a[0] && o + 2 < n) snprintf(out + o, n - o, "; %s", a);
    pn_pso_relay_line(out + strlen(out), n - strlen(out));
    // PEANUTS: the prefetch and the frame path's links on a line of their own, when they changed (the line above is already cut by some callers)
    // PEANUTS: 1024, was 520: the misses by part and by list, the state fills (2026-12-06)
    { static char last[1024]; char b[1024]; vka_pso_prefetch_line(b, sizeof b); if (b[0] && strcmp(b, last)) { memcpy(last, b, sizeof last); VLOG("%s", b); } }
}
// The long-frame log's counters (nvn_present.c), cumulative: pipelines made on the frame path and their time, not the background's, the prewarm's or shader modules
void gpb_create_stats(uint64_t *lib, uint64_t *pso) { if (lib) *lib = 0; if (pso) *pso = counts().frame; }
void gpb_create_ns(uint64_t *lib_ns, uint64_t *pso_ns) { if (lib_ns) *lib_ns = 0; if (pso_ns) *pso_ns = counts().frame_ns; }
// "draws with a hybrid pipeline" of the [longframe] line: on Android, draws recorded with a fast-linked GPL pipeline (before its optimized one took its place); made = pipelines
// linked. (The Mac's hybrid pipelines are its pulling stand-ins; this stub returned 0 on Android until 2026-11-03, whatever GPL did)
void gpb_hybrid_stats(uint64_t *draws, uint64_t *made, uint64_t *none) { if (draws) *draws = atomic_load(&g_hy_draws); if (made) *made = counts().linked; if (none) *none = 0; }
// Pipeline-side attribution for the [longframe] line (vka_extra.c): the saver's time, the frame path's waits for a prewarm thread making the same pipeline
void vka_pso_waits(uint64_t *save_ns, uint64_t *pw_wait_ns) { if (save_ns) *save_ns = pn_vkb_cache_save_ns(); if (pw_wait_ns) *pw_wait_ns = atomic_load(&g_pw_wait_ns); }
// ---------- Graphics pipelines ----------
// The map's value: the pipeline (VK_NULL_HANDLE = failed, its draws skipped), a fast-linked one or not (both change in place when the optimized one is made), being made or not
typedef struct gval { VkPipeline p; uint8_t linked, busy, pw, left; pid_t tid; uint64_t swh; } gval;   // pw, tid: a prewarm thread is making it (busy), that thread (busy_wait); swh, the list record it was made from (sw_used)
typedef struct { vka_shader *sh[VKA_NSTAGE]; VkPipelineLayout layout; vka_gkey k; } gkey_full;   // (sh[5], compute, stays NULL)
static kmap g_gfx = {.klen = sizeof(gkey_full)};
static pthread_cond_t g_busy_cv = PTHREAD_COND_INITIALIZER;
// Every pipeline is made by crates/rt-vk-backend/src/pipeline/make.rs: from the driver's cache alone, linked from parts (VK_EXT_graphics_pipeline_library) or whole.
// Who gets it, the queues and the threads are here
#define SHADER_AT(f, g) (offsetof(PnVkbPipelineShader, f) == offsetof(vka_shader, g))
_Static_assert(SHADER_AT(shader, key) && SHADER_AT(modules, modules) && SHADER_AT(atomics, tbuf_ssbo_mask) && SHADER_AT(claims, gs_fx), "PnVkbPipelineShader is the first part of a vka_shader");
#undef SHADER_AT
static PnVkbPipelineMade make_gfx(PnVkbAsk ask, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k) {
    PnVkbPipelineMade o;
    pn_vkb_make_graphics(ask, (const PnVkbPipelineShader *const *)sh, (const PnVkbLayout *)lay, k, &o);
    return o;
}
// The shader parts have a cache of their own (g_pcl, pcl_open), saved apart from the pipelines' (pcl_save: every 30 s of the preparing step and at its end, then when the
// background thread has caught up)
static VkPipelineCache g_pcl;
static pthread_rwlock_t g_pcl_rw = PTHREAD_RWLOCK_INITIALIZER;
static size_t g_pcl_bytes;
static uint64_t g_pcl_fold_ns, g_pcl_last_act_ns, g_pcl_last_act_cnt, g_pcl_chk_ns;
// the in-game parts cache. Once the game runs (pcl_ingame, after the preparing step) the main parts cache is only read: a part it holds is made from it
// (FAIL_ON_PIPELINE_COMPILE_REQUIRED, no compile, nothing added), any other part compiles into g_pcl_dt, a small cache saved alone (<parts>.delta). A save copied
// and wrote the whole main cache while the game ran: Tears of the Kingdom's 418 MB seven times in seven minutes, and a frame-path fetch waited 78-129 ms behind
// the copy (vkGetPipelineCacheData holds the driver's cache). The next start merges the delta into the main cache before the game (pcl_open, pcl_fold)
static VkPipelineCache g_pcl_dt; static _Atomic int g_pcl_ig;
enum { PP_MAX_SHARDS = 256, PP_SHARD_LRU_LOW = 2, PP_SHARD_LRU_HIGH = 4 };
typedef struct {
    char path[1200];
    size_t bytes;
    _Atomic uint64_t last_used;
    uint8_t merged;
    VkPipelineCache cache;
} pp_shard_ent;
static pp_shard_ent g_shards[PP_MAX_SHARDS];
static int g_nshards;
static uint32_t g_pcl_shard_next, g_pcl_active_idx;
static _Atomic uint64_t g_shard_lru_clock;
static int g_shard_lru_cap = PP_SHARD_LRU_LOW;
static VkPipelineCache g_pcl_active;
static _Atomic int g_pp_shard_mode;
static _Atomic uint64_t g_pp_shards_flushed;
static _Atomic uint64_t g_pp_shard_bytes, g_pp_peak_shard_bytes;
static void heap_purge(void);
static int shard_open_file(const char *path, size_t *out_bytes, VkPipelineCache *out_cache) {
    size_t n = 0;
    void *d = pl_slurp(path, &n, PL_MAX_BYTES);
    if (!d || n <= 32) { free(d); return 0; }
    if (!cache_matches(d, n)) { free(d); return 0; }
    VkPipelineCache c = VK_NULL_HANDLE;
    VkPipelineCacheCreateInfo ci = {VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO, .initialDataSize = n, .pInitialData = d};
    VkResult r = vk.vkCreatePipelineCache(V.dev, &ci, NULL, &c);
    free(d);
    if (r || !c) return 0;
    if (out_bytes) *out_bytes = n;
    *out_cache = c;
    return 1;
}
static VkResult shard_try_one(VkPipelineCache c, const VkGraphicsPipelineCreateInfo *ci, int force_fail, VkPipeline *p) {
    VkGraphicsPipelineCreateInfo q = *ci;
    if (force_fail) q.flags |= VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT;
    *p = VK_NULL_HANDLE;
    return vk.vkCreateGraphicsPipelines(V.dev, c, 1, &q, NULL, p);
}
static int shards_probe_open_locked(const VkGraphicsPipelineCreateInfo *ci, VkPipeline *p, VkResult *out_r) {
    for (int i = g_nshards - 1; i >= 0; i--) {
        VkPipelineCache sc = g_shards[i].cache;
        if (!sc) continue;
        VkResult r = shard_try_one(sc, ci, 1, p);
        if (r != VK_PIPELINE_COMPILE_REQUIRED) {
            atomic_store_explicit(&g_shards[i].last_used, atomic_fetch_add_explicit(&g_shard_lru_clock, 1, memory_order_relaxed) + 1, memory_order_relaxed);
            *out_r = r;
            return 1;
        }
    }
    return 0;
}
static VkResult create_timed(VkPipelineCache c, const VkGraphicsPipelineCreateInfo *ci, VkPipeline *p, const char *what, uint64_t vs, uint64_t fs) {
    int bs = (what && !(ci->flags & VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT)) ? pn_vkb_build_begin(what, vs, fs) : -1;
    VkResult r = vk.vkCreateGraphicsPipelines(V.dev, c, 1, ci, NULL, p);
    if (bs >= 0) pn_vkb_build_end(bs);
    return r;
}
static int shards_probe_cold(int kind, uint64_t sh_key, int is_sync_frame, const VkGraphicsPipelineCreateInfo *ci, VkPipeline *p, VkResult *out_r) {
    int cap = g_shard_lru_cap > 0 ? g_shard_lru_cap : PP_SHARD_LRU_LOW;
    pthread_rwlock_rdlock(&g_pcl_rw);
    int n = g_nshards;
    pthread_rwlock_unlock(&g_pcl_rw);
    int lo = 0, hi = -1;
    int budget = pn_pso_shard_idx_plan(n, cap, is_sync_frame != 0, (uint8_t)kind, sh_key, &lo, &hi);
    for (int i = hi; i >= lo && budget > 0; i--) {
        char path[1200];
        pthread_rwlock_rdlock(&g_pcl_rw);
        if (i >= g_nshards || g_shards[i].merged || g_shards[i].cache) {
            pthread_rwlock_unlock(&g_pcl_rw);
            continue;
        }
        memcpy(path, g_shards[i].path, sizeof path);
        pthread_rwlock_unlock(&g_pcl_rw);
        budget--;
        size_t sz = 0;
        VkPipelineCache nc = VK_NULL_HANDLE;
        if (!shard_open_file(path, &sz, &nc)) continue;
        if (pn_prep_gone_any()) {
            vk.vkDestroyPipelineCache(V.dev, nc, NULL);
            return 0;
        }
        VkResult r = shard_try_one(nc, ci, 1, p);
        if (r != VK_SUCCESS) {
            vk.vkDestroyPipelineCache(V.dev, nc, NULL);
            if (r == VK_PIPELINE_COMPILE_REQUIRED) continue;
            *out_r = r;
            return 1;
        }
        VkPipelineCache evict = VK_NULL_HANDLE;
        int installed = 0;
        pthread_rwlock_wrlock(&g_pcl_rw);
        if (i < g_nshards && !g_shards[i].merged && !g_shards[i].cache) {
            uint64_t lu[PP_MAX_SHARDS]; uint8_t op[PP_MAX_SHARDS];
            for (int j = 0; j < g_nshards; j++) {
                op[j] = g_shards[j].cache != VK_NULL_HANDLE;
                lu[j] = atomic_load_explicit(&g_shards[j].last_used, memory_order_relaxed);
            }
            int victim = pn_pso_shard_pick_victim(lu, op, (uint32_t)g_nshards, (uint32_t)cap);
            if (victim >= 0) {
                evict = g_shards[victim].cache;
                g_shards[victim].cache = VK_NULL_HANDLE;
            }
            g_shards[i].cache = nc;
            g_shards[i].bytes = sz;
            atomic_store_explicit(&g_shards[i].last_used, atomic_fetch_add_explicit(&g_shard_lru_clock, 1, memory_order_relaxed) + 1, memory_order_relaxed);
            if (sh_key && i < PP_MAX_SHARDS) pn_pso_shard_idx_record_hit((uint8_t)kind, sh_key, (uint16_t)i);
            installed = 1;
        }
        pthread_rwlock_unlock(&g_pcl_rw);
        if (evict) vk.vkDestroyPipelineCache(V.dev, evict, NULL);
        if (!installed) vk.vkDestroyPipelineCache(V.dev, nc, NULL);
        *out_r = r;
        return 1;
    }
    return 0;
}
static int parts_create(int cache_mode, uint8_t kind, uint64_t vs, uint64_t fs, bool is_sync, const char *what, const void *info, uint64_t *out) {   // PnVkbPipelineHost.make_part
    const VkGraphicsPipelineCreateInfo *ci = info;
    VkPipeline *p = (VkPipeline *)out;
    if (cache_mode <= 0) return create_timed(cache_mode < 0 ? VK_NULL_HANDLE : g_pc, ci, p, what, vs, fs);
    uint64_t sh_key = kind == PN_PSO_PART_VERTEX ? vs : kind == PN_PSO_PART_PIXEL ? fs : (vs ^ (fs * 0x9e3779b97f4a7c15ull));
    int ig = atomic_load_explicit(&g_pcl_ig, memory_order_acquire);
    int is_fetch = (ci->flags & VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT) != 0;
    pthread_rwlock_rdlock(&g_pcl_rw);
    VkPipelineCache pcl = g_pcl, act = g_pcl_active;
    if (!ig && !act) {
        VkResult r = create_timed(pcl ? pcl : g_pc, ci, p, what, vs, fs);
        pthread_rwlock_unlock(&g_pcl_rw);
        return r;
    }
    VkResult r = VK_PIPELINE_COMPILE_REQUIRED;
    if (pcl) {
        r = shard_try_one(pcl, ci, 1, p);
        if (r != VK_PIPELINE_COMPILE_REQUIRED) {
            pthread_rwlock_unlock(&g_pcl_rw);
            return r;
        }
    }
    if (shards_probe_open_locked(ci, p, &r)) {
        pthread_rwlock_unlock(&g_pcl_rw);
        return r;
    }
    if (!ig) {
        r = create_timed(act, ci, p, what, vs, fs);
        if (r == VK_SUCCESS && *p && sh_key && g_pcl_active_idx < PP_MAX_SHARDS && !is_fetch)
            pn_pso_shard_idx_record((uint8_t)kind, sh_key, (uint16_t)g_pcl_active_idx);
        pthread_rwlock_unlock(&g_pcl_rw);
        return r;
    }
    pthread_rwlock_unlock(&g_pcl_rw);
    if (!is_fetch && g_pcl_dt) {
        VkResult dr = shard_try_one(g_pcl_dt, ci, 1, p);
        if (dr != VK_PIPELINE_COMPILE_REQUIRED) return dr;
    }
    if (!is_fetch && shards_probe_cold(kind, sh_key, is_sync, ci, p, &r)) return r;
    *p = VK_NULL_HANDLE;
    return create_timed(g_pcl_dt ? g_pcl_dt : g_pc, ci, p, what, vs, fs);
}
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
static void pipelines_open(void) {
#define ENTRY(f) (void *const *)&vk.f
    PnVkbPipelineHost h = {
        .device = V.dev, .physical = V.pd, .create_graphics = ENTRY(vkCreateGraphicsPipelines), .create_compute = ENTRY(vkCreateComputePipelines),
        .destroy = ENTRY(vkDestroyPipeline), .create_layout = ENTRY(vkCreatePipelineLayout), .destroy_layout = ENTRY(vkDestroyPipelineLayout),
        .format_properties = ENTRY(vkGetPhysicalDeviceFormatProperties), .parts = V.gpl, .cache_control = V.cache_ctl, .depth_clamp = V.depth_clamp, .feedback_loop = V.fb_loop,
        .shared_memory = V.props.limits.maxComputeSharedMemorySize, .repeat = (uint32_t)vka_red_repeat(), .cfg = vka_rt_cfg, .live = live_now, .defaults = vka_hal_defaults,
        .now = cache_now, .classic_pass = classic_pass, .pool_layouts = pool_layouts, .make_part = parts_create,
    };
#undef ENTRY
    pn_vkb_pipelines_open(&h);
}
// The background compiles' gate (crates/rt-vk-backend/src/pipeline/gate.rs)
int plat_maps_count(int *max);
static _Atomic int g_as_depth;   // the asynchronous queue's depth
static void gate_look(PnVkbGateNow *o) {
    o->maps = plat_maps_count(&o->maps_most);
    o->available_mb = vka_hal_mem_avail_mb();
    o->slots = PSO_LIVE_GET(pso_slots, -1);
    o->set = o->slots >= 0 || vka_rt_auto_key_set("DM_VK_PSO_SLOTS");
    o->single = vka_hal_defaults()->pso_single_slot;
}
static void gate_pause(bool ahead) { pause_point(ahead); }
static const PnVkbGateHost g_gate_host = {.look = gate_look, .pause = gate_pause, .waiting = (const int *)&g_as_depth, .starting = (const int *)&g_pw_counting};
static int gate_enter(int frame, int heavy) { return pn_vkb_gate_enter(&g_gate_host, frame, heavy, NULL); }
int vka_pso_compile_enter(int frame, const _Atomic int *abort) { return pn_vkb_gate_enter(&g_gate_host, frame, false, (const int *)abort); }
void vka_pso_compile_leave(int tok) { pn_vkb_gate_leave(tok); }
// A job's shaders against the .heavy list: its pre-rasterization (or compute) shader or its fragment shader
static int gate_heavy(const vka_shader *pre, const vka_shader *fs) { return (pre && pn_heavy_has(pre->key)) || (fs && pn_heavy_has(fs->key)); }
static uint64_t gate_hold(int tok, uint64_t key) { return pn_vkb_gate_hold(&g_gate_host, tok, key); }
// The background thread that makes the optimized pipelines, one after another, oldest first; each takes its linked pipeline's place in its map entry
typedef struct opt_job { struct opt_job *next; gval *g; vka_shader *sh[VKA_NSTAGE]; vka_layout lay; vka_gkey k; } opt_job;
static opt_job *g_opt_head, **g_opt_tail = &g_opt_head; static pthread_mutex_t g_opt_mu = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t g_opt_cv = PTHREAD_COND_INITIALIZER;
static uint64_t g_nopt;
static _Atomic uint64_t g_opt_waiting;   // _Atomic so pf_main yields to opt_main
static void *opt_main(void *a) {
    (void)a; pthread_setname_np(pthread_self(), "vk-psopt"); vka_fp_host("vk-psopt");
    // Under the game's threads, as the prewarm and asynchronous threads: nothing waits for an optimized pipeline (its linked one draws meanwhile). Before 2026-11-10 it kept
    // the priority of the thread that queued its first job: nice 10 when that was an asynchronous thread, but the replay thread's -8 without DM_VK_PSO_ASYNC (the default),
    // so every optimized compile (60-130 ms each on Turnip) competed with the recording and the game's threads for a core
    setpriority(PRIO_PROCESS, 0, 10);
    for (;;) {
        pause_point(1);
        pthread_mutex_lock(&g_opt_mu);
        while (!g_opt_head) pthread_cond_wait(&g_opt_cv, &g_opt_mu);
        opt_job *j = g_opt_head; g_opt_head = j->next; if (!g_opt_head) g_opt_tail = &g_opt_head;
        pthread_mutex_unlock(&g_opt_mu);
        const vka_shader *pre = j->sh[7] ? j->sh[7] : j->sh[0];
        uint64_t key = pre ? pre->key : (j->sh[1] ? j->sh[1]->key : 0);
        while (atomic_load(&g_as_depth) > 0) { usleep(2000); pause_point(1); }   // PEANUTS: not while a draw waits for its pipeline (Turnip compiles one at a time)
        int tok = gate_enter(0, gate_heavy(pre, j->sh[1]));   // speculative: its linked pipeline draws meanwhile
        gate_hold(tok, key);
        VkPipeline p = (VkPipeline)make_gfx(PnVkbAsk_Twin, j->sh, &j->lay, &j->k).pipeline;
        pn_vkb_gate_leave(tok);
        pthread_mutex_lock(&g_mu);
        if (p) { __atomic_store_n(&j->g->p, p, __ATOMIC_RELEASE); __atomic_store_n(&j->g->linked, 0, __ATOMIC_RELEASE); g_nopt++; }   // a failure keeps the linked pipeline (logged)
        atomic_fetch_sub(&g_opt_waiting, 1);
        pthread_mutex_unlock(&g_mu);
        free(j);
    }
    return NULL;
}
static void opt_queue(gval *g, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k) {
    static int ok;
    if (!PSO_LIVE_GET(gpl_opt, true)) return;   // PEANUTS: 0: no optimized pipelines, the linked ones stay (they draw a little slower; the one background slot is the frame misses')
    opt_job *j = malloc(sizeof *j); if (!j) return;
    j->next = NULL; j->g = g; memcpy(j->sh, sh, sizeof j->sh); j->lay = *lay; j->k = *k;
    if (!ok) { pthread_t th; static _Atomic int tried; if (!atomic_exchange(&tried, 1)) { ok = !pthread_create(&th, NULL, opt_main, NULL); if (ok) pthread_detach(th); else VRED("pipeline optimizer thread not started: linked pipelines stay"); } }
    if (!ok) { free(j); return; }
    pthread_mutex_lock(&g_mu); atomic_fetch_add(&g_opt_waiting, 1); pthread_mutex_unlock(&g_mu);
    pthread_mutex_lock(&g_opt_mu); *g_opt_tail = j; g_opt_tail = &j->next; pthread_cond_signal(&g_opt_cv); pthread_mutex_unlock(&g_opt_mu);
}
void vka_gpl_line(char *out, size_t n) {
    PnVkbPipelineCounts c = counts();
    pthread_mutex_lock(&g_mu);
    if (n) snprintf(out, n, "libraries %llu vertex input / %llu pre-rasterization / %llu fragment shader / %llu fragment output / %llu combined, %.0f ms; %llu linked (%.1f ms), %llu optimized in the background, %llu waiting; "
                    "cache-only tries %llu hit / %llu missed (%.0f ms in the misses)%s",
                    (unsigned long long)c.parts[0], (unsigned long long)c.parts[1], (unsigned long long)c.parts[2], (unsigned long long)c.parts[3], (unsigned long long)c.parts[4], c.parts_ns / 1e6,
                    (unsigned long long)c.linked, c.link_ns / 1e6, (unsigned long long)g_nopt, (unsigned long long)atomic_load(&g_opt_waiting), (unsigned long long)c.cache_hits, (unsigned long long)c.cache_misses,
                    c.cache_miss_ns / 1e6, pn_vkb_parts_off() ? "; OFF for this run (pre-rasterization refused)" : "");
    pthread_mutex_unlock(&g_mu);
}
// ---------- The prewarm list ----------
// The pipeline keys a run made on its frame path and those the runs used (Smoother next start) are crates/rt-pso/src/prewarm; DM_VK_PREWARM background threads (nice 10) make
// them again as soon as the next run makes its first pipeline. With the driver's pipeline cache warm each costs 1-4 ms on a background core; with it cold (a new driver) each
// is a compile, still off the frame path. A run makes at most DM_VK_PREWARM_MAX of them (default 8192): about 1 KB of host memory each, plus the driver's pipeline
static uint32_t g_pw_limit, g_pw_mesh_count, g_pw_load_n;   // one ordered list shared by the workers; the list's records
static _Atomic uint32_t g_pw_next, g_pw_next_mesh, g_pw_tix, g_pw_done, g_pw_made, g_pw_had, g_pw_bad; static uint64_t g_pw_t0;
// A graphics pipeline's stages as a record's five slots: a vertex pipeline's are its first five, a mesh pipeline's mesh, fragment and task
static void pw_slots(vka_shader *const sh[VKA_NSTAGE], vka_shader *s5[5], int *kind) {
    if (sh[7]) { *kind = PN_PREWARM_MESH; s5[0] = sh[7]; s5[1] = sh[1]; s5[2] = sh[6]; s5[3] = s5[4] = NULL; }
    else { *kind = PN_PREWARM_GRAPHICS; for (int i = 0; i < 5; i++) s5[i] = sh[i]; }
}
// A pipeline the frame path made: into the list unless it is there. sh: the record's five slots. One of a derived shader is left out (its key names no library shader), but a
// transform feedback capture variant's is kept with its layout for Smoother next start
static void pw_note(int kind, vka_shader *const sh[5], const void *kb, uint32_t klen) {
    uint64_t key[5];
    vka_tf_layout l;
    bool capture = kind == PN_PREWARM_GRAPHICS && vka_tf_is_variant(sh[0]);
    for (int i = 0; i < 5; i++) {
        if (vka_shader_is_variant(sh[i]) && (i || !capture)) return;
        key[i] = sh[i] ? sh[i]->key : 0;
    }
    if (capture) {
        key[0] = sh[0]->e->key;
        if (!vka_tf_layout_of(sh[0], &l)) return;
    }
    pn_prewarm_made((uint8_t)kind, key, kb, klen, capture ? &l : NULL);
}
static PnPrewarmOrder g_sw_order;   // immutable while prewarm workers run
static uint32_t g_sw_tf_n; static _Atomic uint32_t g_sw_tf_next;   // pw_start: the capture pipelines the prewarm makes, and the next one a thread takes
static int sw_on(void) { return pn_prewarm_learning(PSO_CFG_GET(shaderwatch, false)); }
// The first use of a pipeline the prewarm made from a record (gfx_obtain / cs_obtain, caller holds g_mu): that record is this run's too
static void sw_used(gval *g) { pn_prewarm_used(__atomic_exchange_n(&g->swh, 0, __ATOMIC_RELAXED)); }
// The switch turned while the game runs (Bridge.shaderWatchLearn). What this start made ahead was the start's: the next start follows it
void vka_pso_watch_learn(int on) {
    sw_on();   // (the environment's value read first, so this one wins)
    pn_prewarm_learn(on != 0);
}
static void sw_step(uint32_t *cur) {   // pw_main, after each record: the start's count while it waits for the threads, and one of those done
    if (atomic_load(&g_pw_counting)) atomic_fetch_add(&g_pw_processed, 1);
    if (pn_pso_prewarm_learned(g_sw_order, *cur))
        atomic_fetch_add(&g_sw_hot_done, 1);
    *cur = UINT32_MAX;
}
// The runs before's pipelines this start made ahead: those handled, less the ones left out to spare memory (pw_main)
static uint32_t sw_made(void) {
    uint32_t done = atomic_load(&g_sw_hot_done), spared = atomic_load(&g_sw_spared);
    return done > spared ? done - spared : 0;
}
// vka_pso_prepare_launch: the start waits for those records only; the threads go on with the rest of the list in the background (where the driver prewarms it)
static void sw_wait_hot(void) {
    uint64_t t0 = now_ns();
    while (atomic_load(&g_sw_hot_done) < g_sw_hot_n && atomic_load(&g_pw_running) > 0 && !atomic_load(&g_pp_skip)) usleep(5000);
    for (int i = 0; i < g_pw_threads; i++) pthread_detach(g_pw_workers[i]);
    atomic_store(&g_pw_counting, 0); atomic_store(&g_sw_wait, 0);   // the start's progress is pp_prepare's from here (it counts in g_pw_processed); detached prewarm
                                                                     // workers keep running in the background without blocking pp_prepare
    uint32_t done = sw_made();
    VLOG("Smoother next start: %u of the %u pipelines the runs before used made before the game starts, in %.2f s%s%s", done, g_sw_hot_n, (now_ns() - t0) / 1e9,
         atomic_load(&g_pp_skip) ? " (Play anyway)" : done < g_sw_hot_n ? " (the threads stopped: memory)" : "",
         g_sw_only ? "; the rest of the list is not made ahead on this driver" : "; the rest of the list follows in the background");
}
// where: " on the frame path", or " in the background" for an asynchronous one (DM_VK_PSO_ASYNC; ms then counts from the miss)
static void pw_explain(int kind, vka_shader *const sh[5], const vka_gkey *k, uint32_t klen, double ms, int linked, const char *where) {
    uint64_t key[5];
    for (int i = 0; i < 5; i++) key[i] = sh[i] ? sh[i]->key : 0;
    pn_prewarm_explain((uint8_t)kind, key, (const uint8_t *)k, klen, ms, linked != 0, where, PSO_CFG_GET(prewarm_why, 64));
}
static gval *gfx_obtain(const gkey_full *fk, uint64_t h, size_t len, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k, int prewarm, int *made);
static VkPipeline cs_obtain(vka_shader *cs, const vka_layout *lay, int prewarm, int *made, uint64_t umask, uint64_t smask, uint64_t fmask, uint64_t h4mask, uint64_t h2mask, int frame);   // fmask / h4mask / h2mask (vka_spv_img_floatize)
static uint64_t rss_anon_mb(void) {
    FILE *f = fopen("/proc/self/status", "r");
    char line[128];
    uint64_t kb = 0;
    while (f && fgets(line, sizeof line, f)) {
        if (!strncmp(line, "RssAnon:", 8)) {
            kb = strtoull(line + 8, NULL, 10);
            break;
        }
    }
    if (f) fclose(f);
    return kb >> 10;
}
static void heap_purge(void) {
#if defined(__BIONIC__) && defined(M_PURGE)
    mallopt(M_PURGE, 0);
#elif defined(__GLIBC__)
    malloc_trim(0);
#endif
}
static _Atomic uint64_t g_pw_memwait_ns, g_pw_heavywait_ns;
// A record of a run that drew mesh draws through compute (vka_memu.c): a compute form or a vertex shader of a task / mesh shader, whose keys are no library keys
static int pw_memu_rec(const PnPrewarmRecord *r) {
    if (r->kind == PN_PREWARM_MESH) return 0;
    for (int s = 0; s < (r->kind == PN_PREWARM_COMPUTE ? 1 : 5); s++) if (r->shaders[s] && vka_shader_memu_key(r->shaders[s])) return 1;
    return 0;
}
// The numbers of the quick menu's Peanuts tab (dev.peanuts.shaders.HostWatch through Bridge.shaderWatch, engine/peanuts/peanuts_shaderwatch.c): pn_prewarm_watch
void vka_pso_watch(int out[5]) {
    out[0] = -1;
    out[1] = out[2] = out[3] = out[4] = 0;
    if (!pn_prewarm_is_ready()) return;   // before any switch is read: the quick menu may ask while the game still loads
    int prewarm_set = 0;
    bool ahead = pso_prewarm_threads(&prewarm_set) > 0;
    uint32_t max = pn_pso_prewarm_cap_for_ram(PSO_CFG_GET(prewarm_max, 8192u), pn_env_get("DM_VK_PREWARM_MAX") != NULL, pn_mem_total_mb_cached());
    sw_on();
    pn_prewarm_watch(ahead, prewarm_set != 0, max, sw_made(), out);
}
// Smoother next start (learning on): one of the capture pipelines the runs before made (sw_tf_*), by a prewarm thread before the list's records: its
// shaders from the library, the capture variant made with the layout it was learned with (vka_tf_learned), its pipeline as the frame path asks for it (the variant
// takes the base shader's layout, vka_draw.c). One whose shaders the library no longer has, which this device cannot capture, or of the other vertex input form, is
// skipped and ages out
static _Atomic uint32_t g_sw_tf_made, g_sw_tf_skip;
static void sw_tf_make(uint32_t t) {
    PnPrewarmCapture e;
    if (!pn_prewarm_capture(t, &e)) return;
    vka_shader *sh[VKA_NSTAGE]; memset(sh, 0, sizeof sh);
    const vka_gkey *k = e.key;
    int bad = k->vin_static != (uint32_t)!V.vin_dyn;
    for (int s = 0; s < 5 && !bad; s++) if (e.shaders[s] && !(sh[s] = vka_shader_by_key(e.shaders[s]))) bad = 1;
    if (!bad && !(sh[0] = vka_tf_learned(sh[0], e.layout))) bad = 1;
    vka_layout lay;
    if (!bad && !vka_layout_of(sh, 0, &lay)) bad = 1;
    if (bad) { atomic_fetch_add(&g_sw_tf_skip, 1); atomic_fetch_add(&g_sw_hot_done, 1); return; }
    int tok = gate_enter(0, gate_heavy(sh[0], sh[1]));
    atomic_fetch_add(&g_pw_heavywait_ns, gate_hold(tok, sh[0]->key));
    t_sw_h = e.hash;   // (the entry made notes it at its first use: sw_used)
    gkey_full fk; memset(&fk, 0, sizeof fk); memcpy(fk.sh, sh, sizeof fk.sh); fk.layout = lay.layout; fk.k = *k;
    size_t len = k->vin_static ? sizeof fk : offsetof(gkey_full, k.va);
    int made = 0;
    gfx_obtain(&fk, fnv(&fk, len, 1469598103934665603ull), len, sh, &lay, &fk.k, 1, &made);
    pn_vkb_gate_leave(tok);
    if (made) { atomic_fetch_add(&g_pw_made, 1); atomic_fetch_add(&g_sw_tf_made, 1); } else atomic_fetch_add(&g_pw_had, 1);
    atomic_fetch_add(&g_sw_hot_done, 1);
}
static void *pw_main(void *a) {
    (void)a; pthread_setname_np(pthread_self(), "vk-prewarm"); vka_fp_host("vk-prewarm");
    setpriority(PRIO_PROCESS, 0, 10);   // this thread (Linux: per-thread nice), under the game's threads
    // wait for the starter to publish how many threads it created.
    pthread_mutex_lock(&g_pw_start_mu); pthread_mutex_unlock(&g_pw_start_mu);
    uint32_t n = g_pw_load_n, nm = g_pw_mesh_count, limit = g_pw_limit, me = atomic_fetch_add(&g_pw_tix, 1);
    // Every thread but the first waits while the phone has less than DM_VK_PREWARM_MEM_MB (default 2048) available: compiles take the driver hundreds of MB each, and
    // with the game's first 3D scene loaded the phone had 1.1-1.9 GB left; four threads then ran it out (Turnip run t-tur1c: MemAvailable 0.38 GB, mprotect failing with
    // ENOMEM, a crash at 83 s). The first thread goes on as the frame path would make the same pipelines one at a time anyway
    uint32_t mem_mb = PSO_CFG_GET(prewarm_mem_mb, 2048u);
    // Each build goes through the gate (gate_enter: the frame's compiles first, as many at once as memory allows, a known long one alone) and holds while another build
    // of the same shader runs (gate_hold)
    uint32_t sw_cur = UINT32_MAX;   // PEANUTS: the record in hand, for sw_step (Smoother next start)
    for (;; sw_step(&sw_cur)) {   // PEANUTS: report each processed key while the start waits for them (sw_step, g_pw_counting)
        pause_point(!atomic_load(&g_pw_counting));
        vka_pwq_worker_yield(&g_pw_quiesce, &g_pp_skip);
        // PEANUTS: on a driver that does not prewarm, every thread stops (before the wait below, which would wait for a thread that stopped)
        uint64_t avail = g_sw_only ? vka_hal_mem_avail_mb() : 0;
        if (g_sw_only) {
            if (pn_pso_prewarm_should_stop(avail, pn_mem_total_mb_cached(), mem_mb)) {
                static _Atomic int once;
                if (!atomic_exchange(&once, 1))
                    VLOG("Smoother next start: the prewarm stopped at %llu MB available (DM_VK_PREWARM_MEM_MB=%u or <25%% of %llu MB): this driver holds memory for each pipeline",
                         (unsigned long long)avail, mem_mb, (unsigned long long)pn_mem_total_mb_cached());
                break;
            }
        }
        if (me > 0 && mem_mb && !g_sw_only) { uint64_t t0 = 0, av; while ((av = vka_hal_mem_avail_mb()) && av < mem_mb && nm < limit && atomic_load(&g_pw_next) < limit - nm) { if (!t0) t0 = now_ns(); usleep(250000); pause_point(!atomic_load(&g_pw_counting)); }   // PEANUTS: !g_sw_only
                                if (t0) atomic_fetch_add(&g_pw_memwait_ns, now_ns() - t0); }
        if (g_sw_tf_n && !atomic_load(&g_pp_skip)) { uint32_t t = atomic_fetch_add(&g_sw_tf_next, 1); if (t < g_sw_tf_n) { if (!vka_pwq_worker_enter(&g_pw_quiesce, &g_pp_skip)) break; sw_tf_make(t); vka_pwq_worker_leave(&g_pw_quiesce); continue; } }   // Smoother next start's capture pipelines first (sw_tf_make)
        uint32_t i = me == 0 ? atomic_fetch_add(&g_pw_next_mesh, 1) : nm;   // the mesh thread: the next mesh record while there is one
        if (i >= nm) { uint32_t q = atomic_fetch_add(&g_pw_next, 1); i = nm + q; }
        if (i >= limit || atomic_load(&g_pp_skip)) break;   // match the startup progress total; Play anyway
        sw_cur = i;
        // on a driver that does not prewarm, what only older runs used holds memory the game may need: made only with memory to spare
        if (g_sw_only && pn_pso_prewarm_spares(g_sw_order, i, avail, mem_mb)) {
            atomic_fetch_add(&g_sw_spared, 1);
            continue;
        }
        PnPrewarmRecord r;
        if (!pn_prewarm_record(i, &r)) break;
        vka_shader *sh[VKA_NSTAGE]; memset(sh, 0, sizeof sh); int bad = !r.usable;
        if (bad) {}
        else if (!V.memu && pw_memu_rec(&r)) continue;   // (mesh draws native here: a run through compute's compute forms and vertex pipelines are not made, the record kept)
        else if (r.kind == PN_PREWARM_COMPUTE) { if (!(sh[5] = vka_shader_by_key(r.shaders[0]))) bad = 1; }
        else if (r.kind == PN_PREWARM_MESH && V.memu) continue;   // (mesh draws through compute: no mesh pipeline, the record kept; their compute forms and vertex pipelines have records of their own)
        else if (r.kind == PN_PREWARM_MESH) {   // the frame path's stages of a mesh draw (vka_draw.c): task 6, mesh 7, fragment 1
            if (!(sh[7] = vka_shader_by_key(r.shaders[0])) || !(sh[1] = vka_shader_by_key(r.shaders[1])) || (r.shaders[2] && !(sh[6] = vka_shader_by_key(r.shaders[2])))) bad = 1;
        }
        else {
            for (int s = 0; s < 5 && !bad; s++) if (r.shaders[s] && !(sh[s] = vka_shader_by_key(r.shaders[s]))) bad = 1;
            // A mesh shader's generated vertex shader with a pixel shader whose inputs it does not write: no draw pairs them, so a record of an older host (before
            // 73ed0b5c a draw met twice in a look-ahead took its first meeting's vertex shader: peanuts-docs/reference/rendering.md "Mesh draws through compute matched to the
            // wrong meeting of a record"), which Qualcomm's driver refuses with -13 at every start. Dropped
            if (!bad && sh[0] && sh[0]->memu == 2 && !vka_memu_vs_feeds(sh[0], sh[1])) {
                bad = 3; static _Atomic int n; if (atomic_fetch_add(&n, 1) < 4) VLOG("prewarm: record of vertex %016llx and pixel %016llx dropped: the mesh shader's vertex shader does not write the pixel shader's inputs (a record of an older host)",
                                                                                (unsigned long long)sh[0]->key, (unsigned long long)sh[1]->key);
            }
        }
        vka_layout lay;
        if (!bad && !vka_layout_of(sh, r.kind == PN_PREWARM_COMPUTE, &lay)) bad = 1;
        int tok = -1;
        if (!bad) {   // through the gate after the frame's compiles (gate_enter), then held while another build of this shader runs (gate_hold)
            const vka_shader *pre = r.kind == PN_PREWARM_COMPUTE ? sh[5] : r.kind == PN_PREWARM_MESH ? sh[7] : sh[0];
            uint64_t key = pre ? pre->key : 0;
            while (atomic_load(&g_as_depth) > 0 && !atomic_load(&g_pw_counting)) { usleep(2000); pause_point(!atomic_load(&g_pw_counting)); }   // PEANUTS: while the game runs, not while a draw waits for its pipeline (as pf_main, opt_main)
            tok = gate_enter(0, gate_heavy(pre, r.kind == PN_PREWARM_COMPUTE ? NULL : sh[1]));
            atomic_fetch_add(&g_pw_heavywait_ns, gate_hold(tok, key));
        }
        int made = 0;
        t_sw_h = bad ? 0 : r.hash;   // the entry made from this record notes it (sw_used)
        if (bad) { atomic_fetch_add(&g_pw_bad, 1); pn_prewarm_broken(i); }
        else if (!vka_pwq_worker_enter(&g_pw_quiesce, &g_pp_skip)) { pn_vkb_gate_leave(tok); break; }
        else {
            if (r.kind == PN_PREWARM_COMPUTE) { uint64_t m5[5] = {0, 0, 0, 0, 0}; if (r.len == 16 || r.len == 40) memcpy(m5, r.key, r.len); cs_obtain(sh[5], &lay, 1, &made, m5[0], m5[1], m5[2], m5[3], m5[4], 0); }   // the retyped variant's masks (40: with float images)
            else {
                vka_gkey k; memset(&k, 0, sizeof k); memcpy(&k, r.key, r.len < sizeof k ? r.len : sizeof k);
                if (k.vin_static != (uint32_t)!V.vin_dyn) {
                    // count this as dropped on this driver, and keep the other vertex-input mode's key on disk.
                    bad = 1;
                    atomic_fetch_add(&g_pw_bad, 1);
                } else {
                    gkey_full fk; memset(&fk, 0, sizeof fk); memcpy(fk.sh, sh, sizeof fk.sh); fk.layout = lay.layout; fk.k = k;
                    size_t len = k.vin_static ? sizeof fk : offsetof(gkey_full, k.va);
                    gfx_obtain(&fk, fnv(&fk, len, 1469598103934665603ull), len, sh, &lay, &k, 1, &made);
                }
            }
            vka_pwq_worker_leave(&g_pw_quiesce);
        }
        pn_vkb_gate_leave(tok);
        if (made) atomic_fetch_add(&g_pw_made, 1); else if (!bad) atomic_fetch_add(&g_pw_had, 1);
        setpriority(PRIO_PROCESS, 0, 10);   // back under the game's threads if a waiting frame path raised it (busy_wait)
    }
    if (atomic_fetch_add(&g_pw_done, 1) + 1 == (uint32_t)g_pw_threads) {
        if (pn_guard_leave(PN_GUARD_PREWARM)) VLOG("%s", pn_guard_line());
        VLOG("prewarm: %u of %u pipeline keys in %.1f s on %d threads: %u made, %u already there, %u dropped (shaders no longer in the library, another device's keys); the frame path waited %.0f ms for them; "
             "threads waited %.1f s for memory (DM_VK_PREWARM_MEM_MB), %.1f s for a long compile (VKPG_HEAVY_MS)",
             (unsigned)(atomic_load(&g_pw_made) + atomic_load(&g_pw_had) + atomic_load(&g_pw_bad)), n, (now_ns() - g_pw_t0) / 1e9, g_pw_threads, (unsigned)atomic_load(&g_pw_made),
             (unsigned)atomic_load(&g_pw_had), (unsigned)atomic_load(&g_pw_bad), atomic_load(&g_pw_wait_ns) / 1e6, atomic_load(&g_pw_memwait_ns) / 1e9,
             atomic_load(&g_pw_heavywait_ns) / 1e9);
    }   // end of the last-worker block
    atomic_fetch_sub(&g_pw_running, 1);
    return NULL;
}
// DM_VK_PREWARM threads (default 4, at most 4; 2 before 2026-11-08). With the pipeline cache warm a key costs a few milliseconds (297 in 0.1 s on 2 threads); with it
// cold each is a compile of 60-100 ms, some vertex and mesh ones 2-9 s on Qualcomm's compiler, and Ocarina of Time's title scene alone needs about 130, so the list is
// done before the game's first 3D frame only on more threads. They run at nice 10, under the game's threads, during logos and menus that leave most cores idle.
// Default off on Qualcomm's driver before 512.800 (the HAL's qcom_old): 512.676 appears to keep about 6 MB of memory outside the process per pipeline (MemAvailable against the pipeline count), and the list's ~650 pipelines
// took MemAvailable from 3.3 GB to 1.1-1.6 GB in Fire Emblem Fortune's Weave's opening (321 made without it); the low-memory killer then ended the game in the class showcase. DM_VK_PREWARM=<n> wins
// prepare one ordered list, then either detach or join its workers.
static void pw_start(int wait) {
    int prewarm_set = 0;
    int nt = pso_prewarm_threads(&prewarm_set);
    PnPrewarmKnown known = pn_prewarm_known();
    g_pw_load_n = known.records;
    g_sw_tf_n = sw_on() && V.xfb ? known.captures : 0;   // PEANUTS: Smoother next start's capture pipelines (sw_tf_make; none where the device cannot capture)
    int sw_only = nt <= 0 && !prewarm_set && sw_on() && known.used && g_pw_load_n;   // PEANUTS: Smoother next start on a driver that does not prewarm
    if (sw_only) nt = (int)pn_guard_prewarm_threads(2);   // PEANUTS: the pipelines the runs before used, only, on two threads (sw_order; pw_main stops them when memory is short)
    uint32_t max = PSO_CFG_GET(prewarm_max, 8192u);
    max = pn_pso_prewarm_cap_for_ram(max, pn_env_get("DM_VK_PREWARM_MAX") != NULL, pn_mem_total_mb_cached());
    if (nt <= 0 || !g_pw_load_n || !max) { if (g_pw_load_n) VLOG("prewarm: off (%s): %u keys not made ahead", prewarm_set ? "DM_VK_PREWARM=0" : "the HAL's default (Qualcomm's driver before 512.800) or the guard (DM_VK_ADAPT); DM_VK_PREWARM=4 on", g_pw_load_n); return; }
    // Mesh first (compiled by one worker), then compute, then graphics. Smoother next start (learning on): the records the runs before used first, and the start waits for them
    // alone (sw_wait_hot), with a cold pipeline cache too; on a driver that does not prewarm, only those are made
    g_sw_order = pn_prewarm_plan(max, sw_only);
    g_pw_limit = g_sw_order.count;
    g_pw_mesh_count = g_sw_order.mesh;
    g_sw_hot_n = g_sw_order.hot_mesh + g_sw_order.hot_other + g_sw_tf_n;   // (the capture pipelines are the runs before's too: made first, waited for)
    g_sw_only = sw_only; g_sw_wait = g_pw_startup && g_sw_hot_n > 0;
    if (g_sw_wait) wait = 0;   // (a cold cache too: the start waits for those, the rest is made in the background)
    if (sw_on()) VLOG("Smoother next start: %u of the list's %u pipelines are ones the runs before used, and %u transform feedback capture pipelines: made first%s%s", g_sw_hot_n - g_sw_tf_n, g_pw_load_n, g_sw_tf_n,
                      g_sw_wait ? ", before the game starts" : wait ? ", the start waits for the whole list (a cold pipeline cache)" : "", sw_only ? ", and only they (this driver does not prewarm)" : "");
    if (!g_pw_limit && !g_sw_tf_n) return;
    pn_vkb_long_load();   // the shaders earlier runs found long on this driver (build_end)
    g_pw_t0 = now_ns();
    pthread_mutex_lock(&g_pw_start_mu);   // publish worker count before workers enter the loop
    for (int i = 0; i < nt; i++) {
        pthread_t *thread = &g_pw_workers[g_pw_threads];
        atomic_fetch_add(&g_pw_running, 1);
        if (pthread_create(thread, NULL, pw_main, NULL)) { atomic_fetch_sub(&g_pw_running, 1); continue; }   // g_pw_running
        if (!wait && !g_sw_wait) pthread_detach(*thread);   // g_sw_wait (sw_wait_hot detaches them)
        g_pw_threads++;
    }
    if ((wait || g_sw_wait) && g_pw_threads) {   // g_sw_wait
        atomic_store(&g_pw_counting, 1);   // (the threads wait on g_pw_start_mu until it is unlocked below)
        atomic_store(&g_pw_start_total, (int)(wait ? g_pw_limit : g_sw_hot_n));   // g_sw_hot_n
        VLOG("startup prewarm: preparing %u pipeline keys before guest entry", wait ? g_pw_limit : g_sw_hot_n);   // g_sw_hot_n (the rest of the list goes on in the background)
    }
    if (g_pw_threads && !prewarm_set) pn_guard_enter(PN_GUARD_PREWARM);
    pthread_mutex_unlock(&g_pw_start_mu);
    VLOG("prewarm: %u pipeline keys made ahead on %d background threads (DM_VK_PREWARM=0 off)", g_pw_load_n, g_pw_threads);
}
// ---------- Graphics pipelines: the lookup ----------
// The entry of a key, made by this thread when no one has it (made = 1). A key another thread is making (busy): the frame path waits for it (the time goes to the [longframe]
// line's prewarm wait), a prewarm thread goes on to its next key
// The frame path waits for another thread making the same key (caller holds g_mu). A prewarm thread runs at nice 10, under the game's threads, so the frame waited for a
// low-priority build (a priority inversion, worse than making it itself): that thread is raised to the waiter's priority for the rest of its build (pw_main puts itself back
// at nice 10 before its next key)
static void busy_wait(gval *g) {
    uint64_t t0 = now_ns();
    if (g->pw && g->tid > 0) { errno = 0; int me = getpriority(PRIO_PROCESS, 0); if (!(me == -1 && errno)) setpriority(PRIO_PROCESS, (id_t)g->tid, me); }
    while (g->busy) pthread_cond_wait(&g_busy_cv, &g_mu);
    atomic_fetch_add(&g_pw_wait_ns, now_ns() - t0);
}
// DM_VK_PSO_ASYNC=N (restart; default 0 = off): a stopgap for frame-path pipelines on slow compilers (Turnip on the Adreno 740 made Donkey Kong Bananza's fragment shader
// libraries in 77-213 ms, 96 pipelines and 13.7 s of frame waits in 40 s of wall punching). The frame path still makes the cache-only try (a fraction of a millisecond when
// the pipeline cache has it); on a miss the entry is made on one of N background threads (at most 4) and its draws are skipped until it is there, as Eden's asynchronous
// shaders do. A skipped draw is missing from that frame only, except where the game keeps what it drew (a texture drawn once and reused): that stays wrong until redrawn.
// Mesh pipelines are still made on the frame path; compute pipelines go through the same queue (DM_VK_CS_ASYNC, cs_obtain). Open: the cause, slow library compiles on
// Turnip, is not addressed. cs: a compute job (sh[5] its shader, g an entry of g_cs; len, k unused)
typedef struct as_job { struct as_job *next; gval *g; size_t len; vka_shader *sh[VKA_NSTAGE]; vka_layout lay; vka_gkey k; uint64_t t0, cost; int cs; uint64_t um, sm, fm, h4, h2; } as_job;   // um, sm (a retyped compute variant)
static as_job *g_as_head, **g_as_tail = &g_as_head; static pthread_mutex_t g_as_mu = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t g_as_cv = PTHREAD_COND_INITIALIZER;
static _Atomic uint64_t g_as_queued, g_as_made, g_as_skips, g_as_ns, g_as_lat_max_ns; static _Atomic int g_as_depth_max;
// whether the frame path's last lookup that returned no pipeline did so because a background thread is to make it, not because the driver refused it
// (the replay thread's only, as the lookups), and how many pipelines the asynchronous threads have queued or are making: vka_draw.c counts those skips apart from the
// driver's refusals, and the "Preparing graphics" notice says while they happen (vka_warmnote.h)
static int g_last_pending;   // 2: a dispatch's, left out by the compile guard (refused, but the base pipeline must not stand in for a retyped one: vka_draw.c img_retype)
int vka_pso_last_pending(void) { return g_last_pending; }
// (a draw may also be skipped for a pipeline a prewarm thread is making, which is in no queue: counted as one while those threads run, so the notice stays up)
int vka_pso_waiting(void) { int d = atomic_load_explicit(&g_as_depth, memory_order_relaxed); if (d < 0) d = 0; return d + (atomic_load_explicit(&g_pw_running, memory_order_relaxed) > 0 && !d ? 1 : 0); }
// The queue's order (rt-pso pso_gate.rs pn_pso_gate_take_oldest): the job of least predicted cost first, the oldest in its turn; after PN_PSO_GATE_FAIR_MS the oldest job takes turns with the cheapest. Under g_as_mu: g_as_credit (ns)
// the draws not skipped (vka_gfx_pipeline_now): their pipelines by reason (vka_psosync.h: a small target, memory written), the frame time they took, and
// of them those the pipeline cache held after all and those a background thread was already making (waited for)
static _Atomic uint64_t g_sp_n[3], g_sp_ns, g_sp_cached, g_sp_waited;   // g_sp_n by reason: small target, writes memory, within the frame's budget
static int64_t g_as_credit; static uint64_t g_as_cheap_n, g_as_old_n, g_as_lat_cheap_ns, g_as_lat_old_ns;
// A job's predicted cost: the SPIR-V bytes of its stages (a library part's compile on Turnip grew with them: ~25-170 ms under 70 KB, 1.6-3.8 s for the market's
// shaders of 88-130 KB), a shader in the .heavy list (it took PN_PSO_GATE_HEAVY_MS or more before) counted as 64 MiB more, so after every unknown one
static uint64_t as_cost(vka_shader *const sh[VKA_NSTAGE]) {
    uint64_t c = 0;
    for (int i = 0; i < VKA_NSTAGE; i++) {   // every stage: a mesh pipeline's task and mesh shaders (6, 7) too
        const vka_shader *s = sh[i]; if (!s) continue;
        const dmsh_vk_module *m = s->lib && s->e ? vka_shlib_module(s->lib, s->e, DMSH_VK_MOD_BASE) : NULL;
        c += m ? m->size : 65536;
        if (pn_heavy_has(s->key)) c += 64ull << 20;
    }
    return c;
}
static void gfx_build(gval *g, size_t len, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k, int prewarm, int async, uint64_t t_make);
static int gfx_fetch_link(gval *g, size_t len, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k, uint64_t t_make);
static _Atomic uint64_t g_as_fetched;   // queued misses linked from parts that came into the cache meanwhile, without the gate (gfx_fetch_link)
static void cs_build(gval *g, vka_shader *cs, const vka_layout *lay, VkShaderModule csm, uint64_t umask, uint64_t smask, uint64_t fmask, uint64_t h4mask, uint64_t h2mask, int prewarm, int async);   // fmask / h4mask / h2mask (vka_spv_img_floatize)
// the compute warm-up (2026-11-21, after nx2androidX's compute_warm, gfx_vk_exec_xfb.inc). A compute pipeline depends only on its shader and the layout
// its bindings give, so every compute shader of the game's library can be made before the game first dispatches it, with no recording: a first dispatch otherwise made
// it on the frame path (45-105 ms each on Adreno by nx2androidX's count, Ocarina of Time's 3d0d6d61bb9076e7 3.1 s) or, asynchronous, skipped the dispatch until it was
// there. The prewarm list covers only what earlier runs met (none on a first run of a title without a seed). One thread at nice 10 through the gate after the frame's
// compiles (gate_enter 0), cheapest first (as_cost), after the startup prewarm and the list's threads are done; shaders in the .heavy list (long on this driver before) and
// retyped variants (integer images: their masks are known at the dispatch only; the prewarm list's klen 16 records hold those) are left out. A library with more than
// DM_VK_CS_WARM max=<n> (default 256) compute shaders is left alone: nx2androidX's Monster Hunter Rise (4096 or more) ran a phone out of GPU memory. DM_VK_CS_WARM: 1 on
// Turnip, 0 elsewhere (measured on Turnip only; on Qualcomm's driver before 512.800 a pipeline also holds ~6 MB outside the process); 0 / 1 to choose
typedef struct { vka_shader *sh; uint64_t cost; } cw_item;
static int cw_cmp(const void *a, const void *b) { uint64_t x = ((const cw_item *)a)->cost, y = ((const cw_item *)b)->cost; return x < y ? -1 : x > y; }
static void *cw_main(void *a) {
    (void)a; pthread_setname_np(pthread_self(), "vk-cswarm"); vka_fp_host("vk-cswarm");
    setpriority(PRIO_PROCESS, 0, 10);
    while (atomic_load(&g_pw_running) > 0 || atomic_load(&g_pp_busy)) usleep(200000);   // PEANUTS: the prewarm list and pp_prepare first (its compute records are what the game met; the startup wait is theirs)
    int cap = PSO_CFG_GET(cs_warm_max, 256); if (cap < 1) return NULL;
    uint64_t *keys = malloc((size_t)cap * sizeof *keys); cw_item *it = malloc((size_t)cap * sizeof *it);
    int n = keys && it ? vka_shader_lib_stage_keys(DMSH_VK_STAGE_CS, keys, cap) : -1;
    if (n > cap) { VLOG("compute warm-up: none, the library has %d compute shaders (more than DM_VK_CS_WARM=1,max=%d)", n, cap); n = -1; }
    if (n <= 0) { free(keys); free(it); return NULL; }
    pn_vkb_long_load();
    uint64_t t0 = now_ns(); int m = 0, made = 0, had = 0, heavy = 0, bad = 0;
    for (int i = 0; i < n; i++) {
        if (pn_heavy_has(keys[i])) { heavy++; continue; }
        vka_shader *sh = vka_shader_by_key(keys[i]); if (!sh) { bad++; continue; }
        vka_shader *s7[VKA_NSTAGE] = {0}; s7[5] = sh;
        it[m].sh = sh; it[m].cost = as_cost(s7); m++;
    }
    qsort(it, (size_t)m, sizeof *it, cw_cmp);
    uint32_t mem_mb = PSO_CFG_GET(prewarm_mem_mb, 2048u);
    uint64_t stop_ms = (uint64_t)PSO_CFG_GET(cs_warm_stop_ms, 1000u); int stopped = 0;
    for (int i = 0; i < m && !atomic_load(&g_pp_skip); i++) {
        pause_point(1);
        uint64_t av; while (mem_mb && (av = vka_hal_mem_avail_mb()) && av < mem_mb / 2) { usleep(250000); pause_point(1); }   // (half the prewarm's threshold: one thread)
        vka_shader *s7[VKA_NSTAGE] = {0}; s7[5] = it[i].sh; vka_layout lay;
        if (!vka_layout_of(s7, 1, &lay)) { bad++; continue; }
        while (atomic_load(&g_as_depth) > 0) { usleep(2000); pause_point(1); }   // PEANUTS: not while a draw or dispatch waits for its pipeline (as pf_main, opt_main)
        int tok = gate_enter(0, 0); gate_hold(tok, it[i].sh->key);
        int mk = 0; uint64_t tb = now_ns(); cs_obtain(it[i].sh, &lay, 1, &mk, 0, 0, 0, 0, 0, 0);   // fmask / h4mask / h2mask (vka_spv_img_floatize)
        pn_vkb_gate_leave(tok);
        if (mk) made++; else had++;
        // Cheapest first, so one build past DM_VK_CS_WARM stop=<ms> (default 1000; 0 never) means the rest cost as much or more: stopped there. Hyrule Warriors: Age of
        // Calamity's library has 241 compute shaders, and the warm-up took 17 s of the one background slot on Turnip, builds of 1.2-2.6 s among them, of shaders
        // the game dispatches retyped (a variant of its own) or not at all; Super Mario Odyssey's 41 take 51-103 ms each (2026-11-21)
        if (mk && stop_ms && now_ns() - tb > stop_ms * 1000000ull) { stopped = m - i - 1; break; }
        setpriority(PRIO_PROCESS, 0, 10);   // (a waiting frame path may have raised it: busy_wait)
    }
    VLOG("compute warm-up: %d of the library's %d compute shaders made ahead in %.1f s (%d already there, %d left out as long on this driver, %d not made, %d left after a "
         "build past DM_VK_CS_WARM stop=%llu)", made, n, (now_ns() - t0) / 1e9, had, heavy, bad, stopped, (unsigned long long)stop_ms);
    free(keys); free(it);
    return NULL;
}
static void cw_start(void) {
    int cw = PSO_CFG_GET(cs_warm, -1);
    int on = cw < 0 ? vka_hal_defaults()->cs_warm : (cw != 0);
    if (!on) return;   // PEANUTS: Turnip only by default (above)
    pthread_t th; if (!pthread_create(&th, NULL, cw_main, NULL)) pthread_detach(th);
}
static void *as_main(void *a) {
    (void)a; pthread_setname_np(pthread_self(), "vk-psoasync"); vka_fp_host("vk-psoasync");
    setpriority(PRIO_PROCESS, 0, 10);   // under the game's threads, as the prewarm threads: no frame waits for these builds (their draws are skipped instead)
    for (;;) {
        pause_point(0);
        pthread_mutex_lock(&g_as_mu);
        while (!g_as_head) pthread_cond_wait(&g_as_cv, &g_as_mu);
        // The oldest (the head) in its turn, else the cheapest (the first of least cost: arrival order among equals)
        as_job **pp = &g_as_head; int oldest = 1;
        if (!pn_pso_gate_take_oldest(now_ns() - g_as_head->t0, ((uint64_t)PN_PSO_GATE_FAIR_MS * 1000000ull), g_as_credit)) {
            for (as_job **q = &g_as_head; *q; q = &(*q)->next) if ((*q)->cost < (*pp)->cost) pp = q;
            oldest = pp == &g_as_head;   // (the cheapest is the oldest: counted as an oldest pick)
        }
        as_job *j = *pp; *pp = j->next;
        if (g_as_tail == &j->next) g_as_tail = pp;
        pthread_mutex_unlock(&g_as_mu);
        const vka_shader *pre = j->cs ? j->sh[5] : j->sh[7] ? j->sh[7] : j->sh[0];
        uint64_t key = pre ? pre->key : (j->sh[1] ? j->sh[1]->key : 0);
        pthread_mutex_lock(&g_mu); j->g->tid = gettid(); pthread_mutex_unlock(&g_mu);   // a draw that is not skipped may wait for this build and raise this thread (vka_gfx_pipeline_now)
        if (!j->cs && gfx_fetch_link(j->g, j->len, j->sh, &j->lay, &j->k, j->t0)) {   // its parts came into the cache while it was queued: linked without the gate
            atomic_fetch_sub(&g_as_depth, 1); atomic_fetch_add(&g_as_made, 1); atomic_fetch_add(&g_as_fetched, 1); free(j); continue;
        }
        int tok = gate_enter(1, gate_heavy(pre, j->cs ? NULL : j->sh[1]));   // the frame's: its draws (dispatches) are skipped until it is made, so it goes before the speculative ones
        gate_hold(tok, key);
        uint64_t t0 = now_ns();
        if (j->cs) cs_build(j->g, j->sh[5], &j->lay, j->um | j->sm | j->fm ? vka_shader_img_module(j->sh[5], j->um, j->sm, j->fm, j->h4, j->h2) : vka_shader_cs_module(j->sh[5]), j->um, j->sm, j->fm, j->h4, j->h2, 0, 1);   // a retyped variant's module
        else gfx_build(j->g, j->len, j->sh, &j->lay, &j->k, 0, 1, j->t0);
        atomic_fetch_sub(&g_as_depth, 1);
        pn_vkb_gate_leave(tok);
        setpriority(PRIO_PROCESS, 0, 10);   // back under the game's threads if a waiting draw raised it (vka_gfx_pipeline_now)
        uint64_t t1 = now_ns(), lat = t1 - j->t0, cur = atomic_load(&g_as_lat_max_ns);
        while (lat > cur && !atomic_compare_exchange_weak(&g_as_lat_max_ns, &cur, lat)) {}
        pthread_mutex_lock(&g_as_mu);
        if (oldest) { g_as_credit -= (int64_t)(t1 - t0); g_as_old_n++; g_as_lat_old_ns += lat; } else { g_as_credit += (int64_t)(t1 - t0); g_as_cheap_n++; g_as_lat_cheap_ns += lat; }
        if (g_as_credit > (int64_t)PN_PSO_GATE_FAIR_MS * 1000000) g_as_credit = (int64_t)PN_PSO_GATE_FAIR_MS * 1000000;   // (cheap time saved up while nothing was old does not buy a run of oldest picks later)
        pthread_mutex_unlock(&g_as_mu);
        atomic_fetch_add(&g_as_ns, t1 - t0); atomic_fetch_add(&g_as_made, 1);
        free(j);
    }
    return NULL;
}
static int g_as_n;
static void as_start(void) {
    int v = PSO_CFG_GET(pso_async, 0); v = v < 0 ? 0 : v > 4 ? 4 : v;
    for (int i = 0; i < v; i++) { pthread_t th; if (!pthread_create(&th, NULL, as_main, NULL)) { pthread_detach(th); g_as_n++; } }
    if (v) VLOG("asynchronous pipelines: %d of %d background threads (DM_VK_PSO_ASYNC): a pipeline the cache lacks is made off the frame path and its draws are skipped until then", g_as_n, v);
}
static int as_threads(void) { static pthread_once_t once = PTHREAD_ONCE_INIT; pthread_once(&once, as_start); return g_as_n; }
static void as_queue(gval *g, size_t len, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k, uint64_t t0) {
    as_job *j = malloc(sizeof *j);
    if (!j) { gfx_build(g, len, sh, lay, k, 0, 0, t0); return; }
    j->next = NULL; j->g = g; j->len = len; memcpy(j->sh, sh, sizeof j->sh); j->lay = *lay; j->k = *k; j->t0 = t0; j->cost = as_cost(sh); j->cs = 0;
    int d = atomic_fetch_add(&g_as_depth, 1) + 1, m = atomic_load(&g_as_depth_max);
    while (d > m && !atomic_compare_exchange_weak(&g_as_depth_max, &m, d)) {}
    atomic_fetch_add(&g_as_queued, 1);
    pthread_mutex_lock(&g_as_mu); *g_as_tail = j; g_as_tail = &j->next; pthread_cond_signal(&g_as_cv); pthread_mutex_unlock(&g_as_mu);
}
void vka_pso_async_line(char *out, size_t n) {
    if (!n) return;
    out[0] = 0;
    if (as_threads() <= 0) return;
    pthread_mutex_lock(&g_as_mu);
    uint64_t cn = g_as_cheap_n, on = g_as_old_n; double cl = cn ? g_as_lat_cheap_ns / 1e6 / cn : 0.0, ol = on ? g_as_lat_old_ns / 1e6 / on : 0.0;
    pthread_mutex_unlock(&g_as_mu);
    int at_once;
    uint64_t held[2];
    pn_vkb_gate_waits(&at_once, &held[0], &held[1]);
    // "not skipped ..." (the pipelines of the draws that are not skipped: made on the frame path), after the skipped count so a cut line still has it
    snprintf(out, n, "asynchronous: %llu queued, %llu made (%llu of them linked from parts without the gate; %.0f ms in all, longest wait from the miss %.0f ms), deepest queue %d, draws skipped waiting %llu, "
             "not skipped %llu pipelines of small targets + %llu writing memory + %llu within the frame's budget (%.0f ms of frame time, %llu were in the cache, %llu waited for a background thread); "   // PEANUTS
             "background compiles %d at once (%s), their gate held the frame's %.0f ms and the speculative ones %.0f ms; "
             "taken least cost first, the oldest in turn: %llu cheapest (mean wait %.0f ms), %llu oldest (mean wait %.0f ms)",
             (unsigned long long)atomic_load(&g_as_queued), (unsigned long long)atomic_load(&g_as_made), (unsigned long long)atomic_load(&g_as_fetched), atomic_load(&g_as_ns) / 1e6, atomic_load(&g_as_lat_max_ns) / 1e6,   // g_as_fetched
             atomic_load(&g_as_depth_max), (unsigned long long)atomic_load(&g_as_skips),
             (unsigned long long)atomic_load(&g_sp_n[0]), (unsigned long long)atomic_load(&g_sp_n[1]), (unsigned long long)atomic_load(&g_sp_n[2]), atomic_load(&g_sp_ns) / 1e6,   // PEANUTS
             (unsigned long long)atomic_load(&g_sp_cached), (unsigned long long)atomic_load(&g_sp_waited), at_once, "by memory, DM_VK_PSO_SLOTS",
             held[0] / 1e6, held[1] / 1e6,
             (unsigned long long)cn, cl, (unsigned long long)on, ol);
}
// programs prepared before they are drawn.
// The build translates a game's shaders to SPIR-V, but the GPU driver still compiles each to its own code, and until 2026-11-20 it did so at a program's first draw:
// with DM_VK_PSO_ASYNC that draw, and every draw of the program until its parts were compiled, was skipped (black or missing geometry on a first run), and without it
// the frame waited (10-30 ms a shader part on the AYN Thor's Turnip, one compile at a time). The compile of a shader part needs the shaders and their layout, not the
// draw's state (the state is in the vertex input and fragment output parts, which compile nothing), so it is done ahead:
//  - the profile lists the game's programs (games/<id>/shader_pairs.tsv, pso_pairs.tsv: the vertex and pixel shader of every variation in the game's files; the
//    launcher makes them into <id>.pairs, DM_PROFILE_PAIRS). vka_pso_prepare_launch compiles their shader parts into the driver's cache before the game starts, behind the launcher's
//    "Preparing shaders" progress (pp_prepare): once per driver and shader library, minutes for a large game (Super Mario Odyssey: 20,741 pairs);
//  - a program the game sets that the list lacks (nvnProgramSetShaders, gpb_prog_prefetch) is kept in a list beside the prewarm list (<prewarm list>.programs2) and its
//    parts are compiled on a background thread while no draw waits for a pipeline (pf_main); the next start prepares what that thread did not reach;
//  - a draw whose pipeline is missing fetches its shader parts from the driver's cache and links them on the frame path (gfx_obtain: no compile, the link 0.02 ms).
// The parts are compiled for the state most draws have (the base modules, one sample, no alpha test, filled polygons, no depth clamp, the depth mode of the last run):
// a draw with another state misses as before (queued, skipped until made). Super Mario Odyssey sets 26,874 programs while it boots and draws with about 300 of them
// in its first minute and a half: compiled as they were set, in order, the first run's draws waited behind them (14,156 skipped against 1,507), hence the list.
// Switches (restart): DM_VK_PSO_PREP=0 no preparing step, DM_VK_PSO_PREP_THREADS (default 4) its threads, DM_VK_PSO_PREFETCH=0 no background compiles of the
// programs the game sets, DM_VK_PSO_LINK_NOW=0 no fetch and link on the frame path
// A program: its stage keys as nvnProgramSetShaders makes them (prog_key), and the state its shader parts are keyed by when a draw asked for other than the usual
// (all zero, samples 1: what a program set by the game or listed by the profile is prepared with). 64 bytes in the learned programs' file
typedef struct { uint8_t md[6][8]; uint8_t n, fs_variant, alpha_func, a2c, samples, depth_clamp, poly_mode, pad; uint32_t vin_u, vin_s; } prec;
_Static_assert(sizeof(prec) == 64, "prec is a file record");
typedef struct { prec p; uint64_t tex_u[5], tex_s[5]; } lrec;
_Static_assert(sizeof(lrec) == 144, "lrec is a PNTPGRP3 file record");
_Static_assert(offsetof(lrec, tex_s) == offsetof(lrec, tex_u) + sizeof(((lrec *)0)->tex_u), "no padding between tex_u and tex_s");
typedef struct { uint64_t magic, rec_size; } plearn_hdr;
_Static_assert(sizeof(plearn_hdr) == 16, "plearn_hdr is 16 bytes");
#define PLEARN_MAGIC 0x3350524750544e50ull   // "PNTPGRP3"; an older build reading a PNTPGRP3 .programs2 reads it as 64-byte prec records (misaligned entries fail n > 6 or shader lookup harmlessly)
typedef struct { uint64_t magic, lib, pairs_id; uint32_t pairs_done, learn_done, depth_zero, learn_main; } pstamp;   // learn_main (was pad, 0): of learn_done, those in the main file (the rest in <parts>.delta)
#define PSTAMP_MAGIC 0x3250524750544e50ull   // "PNTPGRP2"
#define PSTAMP_LM_SET 0x80000000u   // learn_main written by a host with the in-game cache (an older stamp has 0 there: its pad)
static lrec *g_pairs, *g_learn; static size_t g_npairs, g_nlearn, g_learn_cap, g_learn_saved; static uint64_t g_pairs_id; static int g_learn_upgraded;
static uint64_t *g_pl_set; static size_t g_pl_cap, g_pl_n;   // the programs known (pairs and learned), by a hash free of the stages' order; under g_pl_mu
static pthread_mutex_t g_pl_mu = PTHREAD_MUTEX_INITIALIZER;
static _Atomic uint32_t g_pairs_done, g_learn_done; static _Atomic int g_prep_depth_zero = -1;   // -1: no run has said yet
static char g_pcl_path[1100], g_pl_path[1200]; static uint64_t g_pcl_saved, g_pcl_save_ns;
static char g_pcd_path[1200]; static uint32_t g_learn_main; static int g_pcl_fold;   // the in-game parts cache's file, the learned programs the main file holds, a delta merged at the start (pcl_fold saves the main file)
static _Atomic uint64_t g_pp_made, g_pp_none, g_pp_ns, g_pp_quick;   // g_pp_quick
static _Atomic uint64_t g_pf_set, g_pf_new, g_pf_made, g_pf_ns;
static _Atomic uint64_t g_ln_unready;   // the frame path's misses whose shader parts the cache lacked
// those misses by what the lists held (every one, not only the 60 logged): the program in no list, listed but drawn with another state (a vertex format retype,
// more samples, an alpha test...), listed with the state drawn (prepared for another depth mode or layout, or not prepared yet)
static _Atomic uint64_t g_mr_unlisted, g_mr_state, g_mr_listed;
// The whole lists are prepared only where memory allows: the driver keeps a parts cache in memory once read (Super Mario Odyssey's 251 MB of parts: 460 MB more
// at the end of the same route on the AYN Thor). Under 10000 MiB of RAM only the programs whose draws missed are learned and
// prepared, not the profile's lists nor every program the game sets. DM_VK_PSO_PREP=2: the whole lists whatever the memory
static int prep_full(void) { return PSO_CFG_GET(pso_prep, 1) >= 2 || pn_mem_total_mb_cached() >= 10000; }
static uint64_t prec_hash(const prec *r) {
    uint64_t h = 0;
    for (unsigned i = 0; i < r->n && i < 6; i++) h += fnv(r->md[i], 8, 1469598103934665603ull) * 0x9e3779b97f4a7c15ull;
    h ^= fnv(&r->fs_variant, sizeof *r - offsetof(prec, fs_variant), 1469598103934665603ull) * ((r->fs_variant | r->alpha_func | r->a2c | r->depth_clamp | r->poly_mode | r->pad | r->vin_u | r->vin_s | (r->samples > 1)) ? 1 : 0);
    return h ? h : 1;
}
static uint64_t lrec_hash(const lrec *r) {
    uint64_t h = prec_hash(&r->p), tx = 0;
    for (int i = 0; i < 5; i++) tx |= r->tex_u[i] | r->tex_s[i];
    if (tx) { h ^= fnv(r->tex_u, sizeof r->tex_u + sizeof r->tex_s, 1469598103934665603ull); if (!h) h = 1; }
    return h;
}
static size_t plearn_parse(const uint8_t *buf, size_t len, lrec *dst, size_t cap, int *is_legacy) {
    if (is_legacy) *is_legacy = 0;
    if (!buf || !len) return 0;
    if (len >= 8) {
        uint64_t magic = 0; memcpy(&magic, buf, 8);
        if (magic == PLEARN_MAGIC) {
            if (len < sizeof(plearn_hdr)) return 0;
            plearn_hdr hdr; memcpy(&hdr, buf, sizeof hdr);
            if (hdr.rec_size != sizeof(lrec) || (len - sizeof hdr) % sizeof(lrec) != 0) return 0;
            size_t n = (len - sizeof hdr) / sizeof(lrec);
            size_t cp = n < cap ? n : cap;
            if (dst && cp) memcpy(dst, buf + sizeof hdr, cp * sizeof(lrec));
            return n;
        }
    }
    size_t n = len / sizeof(prec);
    if (is_legacy && n > 0) *is_legacy = 1;
    size_t cp = n < cap ? n : cap;
    if (dst && cp) {
        const prec *op = (const prec *)buf;
        for (size_t i = 0; i < cp; i++) { memset(&dst[i], 0, sizeof dst[i]); dst[i].p = op[i]; }
    }
    return n;
}
static int pl_add(uint64_t h) {   // 1 = new; under g_pl_mu
    if (2 * (g_pl_n + 1) > g_pl_cap) {
        size_t nc = g_pl_cap ? 2 * g_pl_cap : 4096; uint64_t *n = calloc(nc, sizeof *n); if (!n) return 0;
        for (size_t i = 0; i < g_pl_cap; i++) if (g_pl_set[i]) { size_t j = g_pl_set[i] & (nc - 1); while (n[j]) j = (j + 1) & (nc - 1); n[j] = g_pl_set[i]; }
        free(g_pl_set); g_pl_set = n; g_pl_cap = nc;
    }
    size_t j = h & (g_pl_cap - 1);
    while (g_pl_set[j]) { if (g_pl_set[j] == h) return 0; j = (j + 1) & (g_pl_cap - 1); }
    g_pl_set[j] = h; g_pl_n++;
    return 1;
}
static void *pl_slurp(const char *path, size_t *n, size_t limit) {
    *n = 0;
    FILE *f = path && *path ? fopen(path, "rb") : NULL; if (!f) return NULL;
    fseek(f, 0, SEEK_END); long sz = ftell(f); fseek(f, 0, SEEK_SET);
    if (sz >= (long)limit) {
        fclose(f);
        int is_parts = (g_pcl_path[0] && !strcmp(path, g_pcl_path)) || (g_pcd_path[0] && !strcmp(path, g_pcd_path));
        VRED_ONCE("%s is %ld bytes: not read (maximum %zu bytes%s)", path, sz, limit - 1, is_parts ? ", removing" : "");
        if (is_parts) unlink(path);
        return NULL;
    }
    void *d = sz > 0 ? malloc((size_t)sz) : NULL;
    if (d && fread(d, 1, (size_t)sz, f) == (size_t)sz) *n = (size_t)sz; else { free(d); d = NULL; }
    fclose(f);
    return d;
}
// The shader parts' cache, the profile's pairs and the learned programs, read once (pc_open_once, after the pipelines' cache)
// the depth mode the profile's seed was made in (its graphics keys' gl_depth, the majority; 1 = near = 0), -1 without a seed or graphics keys. Before a first
// start's stamp says it, the parts were prepared for near = -w and pf_main threw them away when the game set near = 0: 18 of the 24 seeds of 2026-11-21 are near = 0
// (Hyrule Warriors: Age of Calamity: 3,441 programs prepared in 77 s for nothing, 1,182 compiled again in the session), Super Mario Odyssey's is near = -w
static int prep_depth_seed(void) { return pn_prewarm_depth_zero(dm_vk_prewarm_seed, dm_vk_prewarm_seed_len); }
// the same from this device's prewarm list (<cache>.keys of earlier runs, or the file DM_VK_PREWARM_FILE names: a seed tried without a reinstall), -1 without
// one or graphics keys. Yoshi's Crafted World run with its seed from DM_VK_PREWARM_FILE (2026-11-22) still prepared for near = -w: only the compiled-in seed was read
static int prep_depth_list(void) {
    size_t n = 0;
    uint8_t *d = pl_slurp(g_pw_path, &n, (size_t)64 << 20);
    int zero = pn_prewarm_depth_zero(d, n);
    free(d);
    return zero;
}
static int shard_header_ok(const char *path, size_t *out_bytes) {
    size_t n = pn_pso_cache_file_bytes(path, PL_MAX_BYTES, V.props.vendorID, V.props.deviceID, V.props.pipelineCacheUUID);
    if (out_bytes) *out_bytes = n;
    return n != 0;
}
static void shard_discover(size_t *out_total_bytes) {
    *out_total_bytes = 0;
    g_nshards = 0;
    g_pcl_shard_next = 0;
    if (!g_pcl_path[0]) return;
    char dir[1100];
    const char *slash = strrchr(g_pcl_path, '/');
    const char *base = slash ? slash + 1 : g_pcl_path;
    if (slash) {
        size_t dl = (size_t)(slash - g_pcl_path);
        if (dl >= sizeof dir) return;
        memcpy(dir, g_pcl_path, dl);
        dir[dl] = 0;
    } else {
        strcpy(dir, ".");
    }
    size_t blen = strlen(base);
    DIR *d = opendir(dir);
    if (!d) return;
    // The writer emits one canonical name per index. Walk occupied slots in
    // order without sorting large entries containing atomic fields.
    uint8_t present[PP_MAX_SHARDS] = {0};
    struct dirent *de;
    while ((de = readdir(d))) {
        if (strncmp(de->d_name, base, blen)) continue;
        int idx = pn_pso_shard_index(de->d_name + blen, PP_MAX_SHARDS);
        if (idx >= 0) present[idx] = 1;
    }
    closedir(d);
    for (unsigned idx = 0; idx < PP_MAX_SHARDS; idx++) {
        if (!present[idx]) continue;
        char full[1200];
        snprintf(full, sizeof full, "%s.s%04u.bin", g_pcl_path, idx);
        size_t sz;
        if (!shard_header_ok(full, &sz)) continue;
        pp_shard_ent *e = &g_shards[g_nshards++];
        memset(e, 0, sizeof *e);
        snprintf(e->path, sizeof e->path, "%s", full);
        e->bytes = sz;
        *out_total_bytes += sz;
        g_pcl_shard_next = idx + 1;
    }
}
// the pixel-input cover pairs (crates/rt-pso/src/ppcover.rs) are prepared by default: their vertex shaders' parts are reused by the real programs' background builds. Hyrule
// Warriors: Age of Calamity unseeded on the AYN Thor (2026-12-06): with them 22 misses, 681 draws skipped, longest wait 91 ms, ~7 ms a background build; without
// them 115 misses, 42,240 draws skipped, longest wait 6.0 s, ~150 ms a build. Yoshi's Crafted World (seeded) lost nothing without them but gained 29 s of start.
// DM_VK_PSO_PREP_COVER=0 leaves them out
static void pcl_open(void) {
    if (!V.gpl) return;
    if (*pn_vkb_cache_path()) snprintf(g_pcl_path, sizeof g_pcl_path, "%s.parts", pn_vkb_cache_path());
    if (g_pw_path[0]) snprintf(g_pl_path, sizeof g_pl_path, "%s.programs2", g_pw_path);
    size_t n = 0;
    int legacy_ok = shard_header_ok(g_pcl_path, &n);
    if (!legacy_ok) n = 0;
    size_t shard_bytes = 0;
    shard_discover(&shard_bytes);
    // The pairs: 16 bytes a row (the vertex key, the pixel key, each its 16 hexadecimal digits as bytes)
    size_t pn = 0; uint8_t *pd = prep_full() ? pl_slurp(pso_str(PSO_STR_PROFILE_PAIRS), &pn, PL_MAX_BYTES) : NULL;
    // and the profile's program list (DM_PROFILE_PROGRAMS: games/<id>/vk_programs.bin, PNTPGRP3 16-byte header + 144-byte records or legacy 64-byte records): the
    // programs the game sets that its files do not pair, and the states its draws asked for; after the pairs, as one list
    size_t qn = 0; uint8_t *qd = prep_full() ? pl_slurp(pso_str(PSO_STR_PROFILE_PROGRAMS), &qn, PL_MAX_BYTES) : NULL; size_t nq = plearn_parse(qd, qn, NULL, 0, NULL);
    // PEANUTS: and the programs the profile's pso_manifest.tsv recorded in real play (DM_PROFILE_MANIFEST, made by the launcher from its R rows: dev.peanuts.build.ProfileManifest,
    // the same 64-byte records with their samples and alpha to coverage): the real pixel shaders where the pairs hold only a cover. 12,465 programs over 55 profiles,
    // 7,510 of them in no pair table (2026-12-06). Appended to the program list, so they share its hash in the stamp
    size_t mn = 0; uint8_t *md = prep_full() ? pl_slurp(pso_str(PSO_STR_PROFILE_MANIFEST), &mn, PL_MAX_BYTES) : NULL; size_t nm = mn / sizeof(prec);
    size_t ncps = 0, all_pairs = pn / 16; g_npairs = pd ? (PSO_CFG_GET(pso_prep_cover, true) ? all_pairs : pn_pso_ppcover_drop_cover(pd, all_pairs, &ncps)) : 0;   // PEANUTS: the pixel-input cover pairs left out
    if (nm) VLOG("shader parts: %zu programs of the profile's real-play manifest (DM_PROFILE_MANIFEST) added to the preparing step", nm);   // PEANUTS
    if (g_npairs < all_pairs) VLOG("shader parts: %zu of the profile's %zu pairs left out of the preparing step: vertex shaders paired only with %zu pixel-input cover shader(s) "
                                   "(vertex output padding, not programs the game draws; DM_VK_PSO_PREP_COVER=0)", all_pairs - g_npairs, all_pairs, ncps);
    g_pairs = g_npairs + nq + nm ? calloc(g_npairs + nq + nm, sizeof *g_pairs) : NULL; if (!g_pairs) g_npairs = nq = nm = 0;
    for (size_t i = 0; i < g_npairs; i++) { memcpy(g_pairs[i].p.md[0], pd + 16 * i, 8); memcpy(g_pairs[i].p.md[1], pd + 16 * i + 8, 8); g_pairs[i].p.n = 2; g_pairs[i].p.samples = 1; }
    g_pairs_id = g_npairs ? fnv(pd, g_npairs * 16, 1469598103934665603ull) : 0;
    if (nq) {
        plearn_parse(qd, qn, g_pairs + g_npairs, nq, NULL);
        for (size_t i = 0; i < nq; i++) if (g_pairs[g_npairs + i].p.n > 6) g_pairs[g_npairs + i].p.n = 0;
        g_pairs_id = fnv(qd, qn, g_pairs_id ? g_pairs_id : 1469598103934665603ull);
        g_npairs += nq;
    }
    if (nm) {
        const prec *mp = (const prec *)md;
        for (size_t i = 0; i < nm; i++) { g_pairs[g_npairs + i].p = mp[i]; if (g_pairs[g_npairs + i].p.n > 6) g_pairs[g_npairs + i].p.n = 0; }
        g_pairs_id = fnv(md, nm * sizeof(prec), g_pairs_id ? g_pairs_id : 1469598103934665603ull);
        g_npairs += nm;
    }
    free(pd); free(qd); free(md);
    size_t ln = 0; uint8_t *ld = pl_slurp(g_pl_path, &ln, PL_MAX_BYTES);
    pthread_mutex_lock(&g_pl_mu);
    for (size_t i = 0; i < g_npairs; i++) pl_add(lrec_hash(&g_pairs[i]));
    int l_leg = 0;
    g_nlearn = plearn_parse(ld, ln, NULL, 0, &l_leg); g_learn_cap = g_nlearn + 1024; g_learn = calloc(g_learn_cap, sizeof *g_learn);
    if (g_learn && g_nlearn) { plearn_parse(ld, ln, g_learn, g_nlearn, NULL); g_learn_upgraded = l_leg; } else g_nlearn = 0;
    for (size_t i = 0; i < g_nlearn; i++) { if (g_learn[i].p.n > 6) g_learn[i].p.n = 0; pl_add(lrec_hash(&g_learn[i])); }
    g_learn_saved = g_nlearn;
    pthread_mutex_unlock(&g_pl_mu);
    free(ld);
    // The stamp: how far the lists were compiled into this cache file, for which library and pairs
    char sp[1200]; snprintf(sp, sizeof sp, "%s.done", g_pcl_path);
    size_t sn = 0; pstamp *st = g_pcl_path[0] ? pl_slurp(sp, &sn, PL_MAX_BYTES) : NULL;
    uint32_t pdone = 0, ldone = 0;
    // a cache of another library or list, or one whose stamp is gone, is kept (it was started empty): the driver keys the parts by their shaders' bytes and state,
    // so the lists are walked again and the parts of unchanged shaders are found in it instead of compiled (a fraction of a millisecond each against 10-22 ms); only
    // what changed compiles. Every app update changes the library and often the lists (6 shader chain changes and 101 pair table commits from 2026-11-12 to 11-30),
    // and each one prepared every program again: Tears of the Kingdom's 20,016 in 303 s. Over DM_VK_PSO_PARTS_KEEP_MB (default 640; 0 = never kept) it starts empty,
    // so stale parts cannot pile up toward the 1024 MiB read limit (pl_slurp)
    size_t keep_max = (size_t)PSO_CFG_GET(pso_parts_keep_mb, 640u) << 20; int kept = 0;
    const char *keep_env = pn_env_get("DM_VK_PSO_PARTS_KEEP_MB");
    if ((!keep_env || !*keep_env) && keep_max > (192u << 20)) keep_max = (192u << 20);
    size_t orig_total = n + shard_bytes;
    int have_any = (n > 0) || (g_nshards > 0);
    if (st && sn == sizeof *st && st->magic == PSTAMP_MAGIC) {
        atomic_store(&g_prep_depth_zero, st->depth_zero ? 1 : 0);   // (the last run's depth mode holds whatever the cache)
        if (have_any && st->lib == vka_shader_lib_id() && st->pairs_id == g_pairs_id) { pdone = st->pairs_done; ldone = st->learn_done; uint32_t lm = st->learn_main & PSTAMP_LM_SET ? st->learn_main & ~PSTAMP_LM_SET : ldone; g_learn_main = lm <= ldone ? lm : ldone; }   // an older host's stamp (no flag): all in the main file
        else if (have_any && orig_total <= keep_max) kept = 1;   // another library's or another list's parts: kept, walked again (above)
        else { have_any = 0; }   // started empty
    } else if (have_any && orig_total <= keep_max) kept = 1; else have_any = 0;   // kept (above)
    if (!have_any) {
        pn_pso_shard_idx_op(g_pcl_path, -1);
        for (int i = 0; i < g_nshards; i++) unlink(g_shards[i].path);
        g_nshards = 0;
        g_pcl_shard_next = 0;
        shard_bytes = 0;
        n = 0;
    }
    if (kept) VLOG("shader parts cache %s (%zu bytes, %d shard(s)) is of another shader library or list, or its stamp is gone: kept, the lists are walked again; the parts of unchanged "
                   "shaders are found in it, not compiled (over DM_VK_PSO_PARTS_KEEP_MB it starts empty)", g_pcl_path, orig_total, g_nshards);
    else if (orig_total > keep_max && !have_any)
        VLOG("shader parts cache %s (%.1f MiB) exceeded %.0f MiB cap on stamp mismatch: rebuilding cleanly", g_pcl_path, (double)orig_total / 1048576.0, (double)keep_max / 1048576.0);
    free(st);
    if (atomic_load(&g_prep_depth_zero) < 0) {   // PEANUTS: a first start: the depth mode from this device's prewarm list or the profile's seed, else near = 0, so the parts are not prepared for the other one
        int dz = PSO_CFG_GET(pso_prep_depth0, -1); const char *src = "DM_VK_PSO_PREP_DEPTH0";
        if (dz < 0) { dz = prep_depth_list(); src = "this device's prewarm list"; }   // PEANUTS: then the list, the seed, the profile's depth_mode, else near = 0 (the mode of most games)
        if (dz < 0) { dz = prep_depth_seed(); src = "the profile's seed"; }
        if (dz < 0 && DM_GAME_DEPTH_MODE) { dz = DM_GAME_DEPTH_MODE == 2 ? 1 : 0; src = DM_GAME_DEPTH_MODE == 2 ? "the profile's depth_mode zero" : "the profile's depth_mode gl"; }   // avoid compiling launch-1 shader parts for the wrong depth mode on unseeded titles
        if (dz < 0) { dz = 1; src = "no list or seed says: near = 0, the mode of 18 of the 24 seeded games; DM_VK_PSO_PREP_DEPTH0=0 for near = -w"; }
        if (dz >= 0) { atomic_store(&g_prep_depth_zero, dz ? 1 : 0); VLOG("shader parts: prepared for depth mode %s (%s)", dz ? "near = 0" : "near = -w", src); }
    }
    if (pdone > g_npairs) pdone = (uint32_t)g_npairs;
    if (ldone > g_nlearn) ldone = (uint32_t)g_nlearn;
    atomic_store(&g_pairs_done, pdone); atomic_store(&g_learn_done, ldone);
    void *data = n ? pl_slurp(g_pcl_path, &n, PL_MAX_BYTES) : NULL;
    if (data && n > 32) {
        VkPipelineCacheCreateInfo ci = {VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO, .initialDataSize = n, .pInitialData = data};
        VkResult r = vk.vkCreatePipelineCache(V.dev, &ci, NULL, &g_pcl);
        if (r) {
            g_pcl = VK_NULL_HANDLE;
            n = 0;
        }
    } else {
        n = 0;
    }
    free(data);
    int is_panvk = vka_hal_backend() == VKA_BACKEND_MALI_PANVK;
    uint64_t tram = pn_mem_total_mb_cached();
    g_shard_lru_cap = (int)pn_pso_shard_lru_cap(tram, (uint8_t)is_panvk);
    if (!g_pcl && !g_nshards) {
        VkPipelineCacheCreateInfo ci = {VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO};
        if (vk.vkCreatePipelineCache(V.dev, &ci, NULL, &g_pcl)) g_pcl = VK_NULL_HANDLE;
    }
    if (!n && !g_nshards) { atomic_store(&g_pairs_done, 0); atomic_store(&g_learn_done, 0); }
    size_t merged_bytes = 0;
    int merged_cnt = 0;
    if (g_nshards > 0) {
        int can_merge = pn_pso_shard_can_merge(tram, (uint8_t)is_panvk, (uint64_t)n, (uint64_t)shard_bytes) && vk.vkMergePipelineCaches && vk.vkDestroyPipelineCache;
        if (can_merge) {
            if (!g_pcl) {
                VkPipelineCacheCreateInfo ci = {VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO};
                if (vk.vkCreatePipelineCache(V.dev, &ci, NULL, &g_pcl)) g_pcl = VK_NULL_HANDLE;
            }
            if (g_pcl) {
                for (int i = 0; i < g_nshards; i++) {
                    size_t sb = 0;
                    VkPipelineCache sc = VK_NULL_HANDLE;
                    if (!shard_open_file(g_shards[i].path, &sb, &sc)) continue;
                    if (!vk.vkMergePipelineCaches(V.dev, g_pcl, 1, &sc)) {
                        g_shards[i].merged = 1;
                        merged_bytes += sb;
                        merged_cnt++;
                    }
                    vk.vkDestroyPipelineCache(V.dev, sc, NULL);
                }
                if (merged_cnt) {
                    heap_purge();
                    VLOG("shader parts cache: merged %d shard(s) (%.1f MiB) into runtime cache (RAM %llu MiB)", merged_cnt, (double)merged_bytes / 1048576.0, (unsigned long long)tram);
                }
            }
        } else {
            int opened = 0;
            for (int i = g_nshards - 1; i >= 0 && opened < g_shard_lru_cap; i--) {
                size_t sb = 0;
                VkPipelineCache sc = VK_NULL_HANDLE;
                if (!shard_open_file(g_shards[i].path, &sb, &sc)) continue;
                g_shards[i].cache = sc;
                g_shards[i].bytes = sb;
                atomic_store_explicit(&g_shards[i].last_used, atomic_fetch_add_explicit(&g_shard_lru_clock, 1, memory_order_relaxed) + 1, memory_order_relaxed);
                opened++;
            }
            VLOG("shader parts cache: %d shard(s) (%.1f MiB) in bounded LRU (cap %d, %d open, %s)", g_nshards, (double)shard_bytes / 1048576.0, g_shard_lru_cap, opened, is_panvk ? "PanVK" : "RAM policy");
        }
        pn_pso_shard_idx_op(g_pcl_path, 0);
    }
    g_pcl_bytes = g_pcl ? (n + merged_bytes) : 0;
    // the parts the last runs compiled while the game ran (<parts>.delta, pcl_save): merged into the main cache, which pcl_fold saves before the game. A delta that
    // does not read or merge: the learned programs it held count as not prepared (the stamp's learn_main), so this start prepares them again
    if (g_pcl_path[0]) snprintf(g_pcd_path, sizeof g_pcd_path, "%s.delta", g_pcl_path);
    size_t dn = 0; void *dd = g_pcl ? pl_slurp(g_pcd_path, &dn, PL_MAX_BYTES) : NULL; int dok = 0;
    if (dd && dn > 32 && vk.vkMergePipelineCaches && vk.vkDestroyPipelineCache) {
        VkPipelineCache tmp = VK_NULL_HANDLE; VkPipelineCacheCreateInfo di = {VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO, .initialDataSize = dn, .pInitialData = dd};
        if (cache_matches(dd, dn)
            && !vk.vkCreatePipelineCache(V.dev, &di, NULL, &tmp)) {
            dok = !vk.vkMergePipelineCaches(V.dev, g_pcl, 1, &tmp);
            vk.vkDestroyPipelineCache(V.dev, tmp, NULL);
        }
    }
    free(dd);
    if (dok) { g_pcl_fold = 1; pn_vkb_parts_compiled(1); g_learn_main = atomic_load(&g_learn_done); VLOG("shader parts cache: %zu bytes compiled in earlier runs' play (%s) merged", dn, g_pcd_path); }
    else if (atomic_load(&g_learn_done) > g_learn_main && (g_pcl || !g_pcd_path[0] || !shard_header_ok(g_pcd_path, NULL))) {
        VLOG("shader parts cache: %s %s: %u learned programs prepared again", g_pcd_path, dn ? "did not merge" : "is gone", atomic_load(&g_learn_done) - g_learn_main);
        atomic_store(&g_learn_done, g_learn_main);
    }
    VLOG("shader parts cache %s: %zu bytes read (+%d shards, %.1f MiB); programs: %zu of the profile (%u prepared), %zu set by the game in earlier runs (%u prepared)%s%s", g_pcl_path[0] ? g_pcl_path : "(not kept)", n,
         g_nshards, (double)shard_bytes / 1048576.0, g_npairs, (unsigned)atomic_load(&g_pairs_done), g_nlearn, (unsigned)atomic_load(&g_learn_done), (g_pcl || g_nshards) ? "" : "; no cache made: the parts go into the pipelines' cache",
         prep_full() ? "" : "; under 10000 MiB of memory: only the programs whose draws missed are prepared, not the profile's lists");
}
static void pl_save_learned(void) {
    if (!g_pl_path[0]) return;
    pthread_mutex_lock(&g_pl_mu);
    size_t nl = g_nlearn;
    int dirty = nl != g_learn_saved || (g_learn_upgraded && nl > 0);
    uint8_t *cp = dirty ? malloc(sizeof(plearn_hdr) + nl * sizeof(lrec)) : NULL;
    if (cp) {
        plearn_hdr hdr = {PLEARN_MAGIC, sizeof(lrec)};
        memcpy(cp, &hdr, sizeof hdr);
        if (nl) memcpy(cp + sizeof hdr, g_learn, nl * sizeof(lrec));
    }
    pthread_mutex_unlock(&g_pl_mu);
    if (cp) {
        if (pn_pso_write_whole(g_pl_path, cp, sizeof(plearn_hdr) + nl * sizeof(lrec))) {
            pthread_mutex_lock(&g_pl_mu);
            g_learn_saved = nl;
            g_learn_upgraded = 0;
            pthread_mutex_unlock(&g_pl_mu);
        }
        free(cp);
    }
}
static int pcl_write_stamp(void) {
    if (!g_pcl_path[0]) return 0;
    uint32_t ld = atomic_load(&g_learn_done);
    int ig = atomic_load(&g_pcl_ig) && g_pcl_dt && g_pcd_path[0];
    pstamp st = {PSTAMP_MAGIC, vka_shader_lib_id(), g_pairs_id, atomic_load(&g_pairs_done), ld, (uint32_t)(atomic_load(&g_prep_depth_zero) > 0), (ig ? g_learn_main : ld) | PSTAMP_LM_SET};
    char sp[1200];
    snprintf(sp, sizeof sp, "%s.done", g_pcl_path);
    return pn_pso_write_whole(sp, &st, sizeof st);
}
// The shader parts' cache, its stamp and the learned programs to their files: force 1 now, else when parts were made since and the last save is a minute old
static void pcl_save(int force) {
    uint64_t t = now_ns();
    pl_save_learned();
    int ig = atomic_load(&g_pcl_ig) && g_pcl_dt && g_pcd_path[0];
    if (!ig && atomic_load(&g_pp_shard_mode)) return;
    if ((!g_pcl && !(atomic_load(&g_pcl_ig) && g_pcl_dt)) || !g_pcl_path[0]) return;
    uint64_t made = pn_vkb_parts_compiled(0);
    if (made == g_pcl_saved) return;
    // (the copy holds the driver's cache for its 250 MB: a fetch on the frame path waited 78 ms for one. Not every minute: when the background thread has caught
    // up with the game's programs (pf_main), at a forced save, else every ten minutes)
    // once the game runs, only the in-game cache is copied and written (<parts>.delta, small): no ten-minute floor then, a minute
    if (!force && t - g_pcl_save_ns < (ig ? 60000000000ull : 600000000000ull)) return;
    g_pcl_save_ns = t;
    uint32_t ld = atomic_load(&g_learn_done);
    pstamp st = {PSTAMP_MAGIC, vka_shader_lib_id(), g_pairs_id, atomic_load(&g_pairs_done), ld, (uint32_t)(atomic_load(&g_prep_depth_zero) > 0), (ig ? g_learn_main : ld) | PSTAMP_LM_SET};   // (read before the copy: no more than it holds)   // PEANUTS: learn_main
    const char *path = ig ? g_pcd_path : g_pcl_path;   // PEANUTS
    size_t n = 0; void *d = NULL; VkResult gr = VK_INCOMPLETE;
    if (!ig) pthread_rwlock_rdlock(&g_pcl_rw);
    VkPipelineCache c = ig ? g_pcl_dt : g_pcl;
    if (!c) {
        if (!ig) pthread_rwlock_unlock(&g_pcl_rw);
        return;
    }
    for (int tr = 0; tr < 3 && gr == VK_INCOMPLETE; tr++) {
        size_t q = 0; if (vk.vkGetPipelineCacheData(V.dev, c, &q, NULL) || !q) { gr = VK_ERROR_UNKNOWN; break; }
        if (q >= PL_MAX_BYTES) {
            VRED_ONCE("shader parts cache %s would be %zu MiB (cap %zu MiB): save refused", path, q >> 20, PL_MAX_BYTES >> 20);
            gr = VK_ERROR_OUT_OF_HOST_MEMORY;
            break;
        }
        n = q + q / 4; free(d); d = malloc(n); if (!d) { gr = VK_ERROR_OUT_OF_HOST_MEMORY; break; }
        gr = vk.vkGetPipelineCacheData(V.dev, c, &n, d);
    }
    if (!ig) pthread_rwlock_unlock(&g_pcl_rw);
    if (gr == VK_SUCCESS && n >= PL_MAX_BYTES) {
        VRED_ONCE("shader parts cache %s is %zu MiB (cap %zu MiB): save refused", path, n >> 20, PL_MAX_BYTES >> 20);
        gr = VK_ERROR_OUT_OF_HOST_MEMORY;
    }
    if (gr == VK_SUCCESS) {
        char sp[1200]; snprintf(sp, sizeof sp, "%s.done", g_pcl_path);
        if (!ig) unlink(sp);   // (a cache file without its stamp is walked again: never a stamp ahead of its file)   // a delta is written before its stamp instead (an older stamp holds less)
        if (pn_pso_write_whole(path, d, n) && pn_pso_write_whole(sp, &st, sizeof st)) {
            g_pcl_saved = made;
            if (!ig) {
                g_learn_main = ld;
                if (g_pcd_path[0]) unlink(g_pcd_path);
                g_pcl_fold = 0;
                g_pcl_bytes = n;
                if (!pn_prep_gone_any()) {
                    int left = 0;
                    int32_t remap[PP_MAX_SHARDS];
                    pthread_rwlock_wrlock(&g_pcl_rw);
                    for (int i = 0; i < g_nshards; i++) {
                        remap[i] = -1;
                        if (g_shards[i].merged) {
                            unlink(g_shards[i].path);
                        } else if (g_shards[i].bytes) {
                            remap[i] = left;
                            g_shards[left++] = g_shards[i];
                        }
                    }
                    if (left != g_nshards || !left) pn_pso_shard_idx_remap(g_pcl_path, remap, g_nshards);
                    g_nshards = left;
                    if (!left) g_pcl_shard_next = 0;
                    pthread_rwlock_unlock(&g_pcl_rw);
                }
            }   // PEANUTS: the main file holds the merged delta now
            VLOG("shader parts cache: %zu bytes written to %s (%u of the profile's programs and %u of the game's own prepared), %.0f ms", n, path, st.pairs_done, st.learn_done, (now_ns() - t) / 1e6);
        } else VRED_ONCE("shader parts cache not written to %s", path);
    }
    free(d);
}
// before the game (vka_pso_prepare_launch): a delta merged at the start is saved into the main file (when the preparing step did not save it already), then the
// in-game cache is made: from here on parts compile into it (parts_create) and saves write it alone
static void pcl_fold(void) {
    if (!PSO_CFG_GET(glslc_capture, false) && vka_init()) pc_open();   // (the preparing step may not have opened it: DM_VK_PSO_PREP=0)
    if ((!g_pcl && !g_nshards) || !g_pcl_path[0]) return;
    if (g_pcl_fold && g_pcl) { pn_vkb_cache_alone(pcl_save_all); }
    // A merged delta the main file could not take (a full disk): one cache this run, written whole as before, so the next delta save cannot replace the old one's parts
    if (g_pcl_fold) { VRED_ONCE("shader parts cache: the main file was not written: no in-game cache this run"); return; }
    if (atomic_load(&g_pcl_ig) || !PSO_CFG_GET(pso_parts_delta, true)) return;
    VkPipelineCache dt = VK_NULL_HANDLE;
    if (!g_pcl && g_pcd_path[0]) {
        size_t db = 0;
        shard_open_file(g_pcd_path, &db, &dt);
    }
    if (!dt) {
        VkPipelineCacheCreateInfo ci = {VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO};
        if (vk.vkCreatePipelineCache(V.dev, &ci, NULL, &dt)) dt = VK_NULL_HANDLE;
    }
    if (dt) {
        g_pcl_dt = dt;
        g_pcl_fold_ns = now_ns();
        g_pcl_last_act_ns = g_pcl_fold_ns;
        g_pcl_last_act_cnt = fetches();
        atomic_store_explicit(&g_pcl_ig, 1, memory_order_release);
    } else g_pcl_dt = VK_NULL_HANDLE;
}
static void pcl_maybe_reclaim(uint64_t now) {
    static int inited, enabled = 1;
    if (!inited) {
        inited = 1;
        const char *s = pn_env_get("DM_VK_PSO_PARTS_RECLAIM");
        if (s && atoi(s) == 0) enabled = 0;
    }
    if (!enabled) return;
    if (now - g_pcl_chk_ns < 5000000000ull) return;
    g_pcl_chk_ns = now;
    if (!atomic_load_explicit(&g_pcl_ig, memory_order_acquire) || !g_pcl_dt || g_pcl_fold) return;
    if (!atomic_load_explicit(&g_pp_done, memory_order_acquire) || atomic_load_explicit(&g_pf_busy, memory_order_acquire)) return;
    if (pn_prep_gone_any()) return;   // a preparing thread given up may still be in the driver holding g_pcl_rw: the write lock would wait for it
    if (g_pcl_bytes < (32u << 20) && !g_nshards) return;
    if (!g_pcl_fold_ns || now - g_pcl_fold_ns < 60000000000ull) return;
    uint64_t cnt = fetches();
    if (cnt != g_pcl_last_act_cnt) {
        g_pcl_last_act_cnt = cnt;
        g_pcl_last_act_ns = now;
        return;
    }
    uint32_t avail_mb = vka_hal_mem_avail_mb();
    uint64_t idle_ns = (avail_mb > 0u && avail_mb < 2048u) ? 15000000000ull : 30000000000ull;
    if (now - g_pcl_last_act_ns < idle_ns) return;
    if (!vk.vkDestroyPipelineCache) return;
    VkPipelineCache drop_sh[PP_MAX_SHARDS];
    int ndrop = 0;
    size_t freed_bytes = 0;
    pthread_rwlock_wrlock(&g_pcl_rw);
    VkPipelineCache old = g_pcl;
    g_pcl = VK_NULL_HANDLE;
    for (int i = 0; i < g_nshards; i++) {
        if (g_shards[i].cache) {
            drop_sh[ndrop++] = g_shards[i].cache;
            freed_bytes += g_shards[i].bytes;
            g_shards[i].cache = VK_NULL_HANDLE;
        }
    }
    pthread_rwlock_unlock(&g_pcl_rw);
    if (!old && !ndrop) return;
    double mib = (double)(g_pcl_bytes + freed_bytes) / (1024.0 * 1024.0);
    double idle_s = (double)(now - g_pcl_last_act_ns) / 1e9;
    if (old) {
        g_pcl_bytes = 0;
        vk.vkDestroyPipelineCache(V.dev, old, NULL);
    }
    for (int i = 0; i < ndrop; i++) vk.vkDestroyPipelineCache(V.dev, drop_sh[i], NULL);
    heap_purge();
    VLOG("shader parts cache: reclaimed %.1f MiB (%d shard cache(s)) after %.0fs idle (avail %u MiB; delta cache active)", mib, ndrop, idle_s, avail_mb);
}
// The shader parts of one program, compiled into the driver's cache (or found there). 1 = made; 0 = not a program of this kind (a missing shader, mesh, compute) or refused
static int prog_parts(const lrec *lr, int is_prep) {
    const prec *r = &lr->p;
    vka_shader *sh[VKA_NSTAGE] = {0}; vka_layout lay;
    if (!r->n || r->n > 6 || !vka_shaders_by_keys(r->md, r->n, sh)) return 0;
    if (is_prep) {
        for (int st = 0; st < VKA_NSTAGE; st++) if (sh[st]) vka_shader_pp_pin(sh[st]);
    }
    int ok = 0;
    if (sh[0] && !sh[5] && !sh[6] && !sh[7] && vka_layout_of(sh, 0, &lay)) {
        vka_gkey k; memset(&k, 0, sizeof k);
        k.samples = r->samples ? r->samples : 1; k.topo = (uint8_t)VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST; k.gl_depth = atomic_load(&g_prep_depth_zero) <= 0; k.vin_static = !V.vin_dyn;
        k.fs_variant = r->fs_variant; k.alpha_func = r->alpha_func; k.a2c = r->a2c; k.depth_clamp = r->depth_clamp; k.poly_mode = r->poly_mode; k.vin_u = r->vin_u; k.vin_s = r->vin_s;
        k.patch_cp = r->pad;
        memcpy(k.tex_u, lr->tex_u, sizeof k.tex_u); memcpy(k.tex_s, lr->tex_s, sizeof k.tex_s);
        if (k.fs_variant < VKA_FS_RETYPE) {   // (retyped by the targets' formats: not a state kept here)
            ok = pn_vkb_prepare_parts(!is_prep, (const PnVkbPipelineShader *const *)sh, (const PnVkbLayout *)&lay, &k);   // (the preparing step's guard is pn_prep_slot)
        }
    }
    if (is_prep) {
        for (int st = 0; st < VKA_NSTAGE; st++) if (sh[st]) vka_shader_pp_unpin(sh[st]);
    }
    return ok;
}
// The preparing step (vka_pso_prepare_launch, before the game's code runs): the programs of the lists this cache file lacks, on DM_VK_PSO_PREP_THREADS threads. The
// launcher shows nxhost_prewarm_progress. Every 30 s what is finished so far is saved (a step that is stopped goes on from there)
#define PP_MAXT 8
static _Atomic uint32_t g_pp_next; static uint32_t g_pp_total, g_pp_base_pairs, g_pp_base_learn; static _Atomic uint32_t g_pp_cur[PP_MAXT];
static _Atomic uint32_t g_pp_left = UINT32_MAX;   // the first program a thread left unmade when the step was skipped (those before it are all made)
static const lrec *pp_rec(uint32_t i) {   // the i-th program to prepare: the pairs left, then the learned ones left
    uint32_t np = (uint32_t)g_npairs - g_pp_base_pairs;
    return i < np ? &g_pairs[g_pp_base_pairs + i] : &g_learn[g_pp_base_learn + (i - np)];
}
// The guard (crates/rt-pso prep_guard.rs): the program each thread is in is written to <parts>.inflight, those a killed run left in it go to <parts>.skip and are left out
static _Atomic uint32_t g_pg_skipped; static _Atomic int g_pg_lowmem;
static _Atomic int g_pp_shard_failed;
static _Atomic int g_pp_target_threads = 1;
static _Atomic uint32_t g_pp_actions;
static _Atomic int g_pp_recycle_req[PP_MAXT];
static _Atomic int g_pp_worker_done[PP_MAXT];
static _Atomic uint32_t g_pp_done_since_purge, g_pp_done_since_recycle, g_pp_done_in_shard, g_pp_since_budget;
static _Atomic uint64_t g_pp_baseline_rss_mb, g_pp_peak_rss_mb, g_pp_purge_count, g_pp_recycle_count;
static pthread_mutex_t g_pp_claim_mu = PTHREAD_MUTEX_INITIALIZER;
static void pg_open(void) {
    const char *skip_env = pn_env_get("DM_VK_PSO_SKIP_MIN_AVAIL_MB");
    uint64_t sf = 2560;
    if (skip_env && *skip_env) {
        unsigned long long v = strtoull(skip_env, NULL, 10);
        if (v > 0) sf = (uint64_t)v;
    }
    atomic_store(&g_pg_skip_floor, sf);
    uint64_t base_floor = (uint64_t)PSO_CFG_GET(pso_prep_min_avail_mb, (uint32_t)PN_PSO_PREP_MIN_AVAIL_MB);
    if (atomic_load(&g_pp_skipped) && base_floor < sf) base_floor = sf;
    uint64_t cur = atomic_load(&g_pg_floor);
    while (cur < base_floor && !atomic_compare_exchange_weak(&g_pg_floor, &cur, base_floor)) {}
    if (pn_prep_open(g_pcl_path, PSO_CFG_GET(pso_prep_guard, true), (uint64_t)PSO_CFG_GET(pso_prep_stuck_s, 90u) * 1000u)) VLOG("%s", pn_guard_line());
}
static void *pp_main(void *a) {
    int me = (int)(intptr_t)a; char nm[16]; snprintf(nm, sizeof nm, "vk-psoprep%d", me); pthread_setname_np(pthread_self(), nm); vka_fp_host("vk-psoprep");
    for (;;) {
        if (atomic_load(&g_pp_skip) || atomic_load(&g_pg_lowmem) || pn_vkb_parts_off()) {
            uint32_t nxt = atomic_load(&g_pp_next);
            if (nxt < g_pp_total) {
                uint32_t l = atomic_load(&g_pp_left);
                while (nxt < l && !atomic_compare_exchange_weak(&g_pp_left, &l, nxt)) {}
            }
            atomic_store(&g_pp_cur[me], UINT32_MAX);
            atomic_store(&g_pp_worker_done[me], 1);
            break;
        }
        int tgt = atomic_load(&g_pp_target_threads);
        if (me >= tgt || (atomic_load(&g_pp_actions) & PN_PREP_ACT_THROTTLE_WAIT)) {
            atomic_store(&g_pp_cur[me], UINT32_MAX);
            usleep(200000);
            continue;
        }
        if (atomic_exchange(&g_pp_recycle_req[me], 0)) {
            atomic_store(&g_pp_cur[me], UINT32_MAX);
            atomic_store(&g_pp_worker_done[me], 1);
            return NULL;
        }
        uint64_t fl = atomic_load(&g_pg_floor);
        uint64_t av_now = vka_hal_mem_avail_mb();
        int low_now = pn_pso_prep_low_mem(av_now, fl);
        pthread_mutex_lock(&g_pp_claim_mu);
        uint32_t i = atomic_fetch_add(&g_pp_next, 1);
        if (i < g_pp_total && !atomic_load(&g_pp_skip) && !atomic_load(&g_pg_lowmem) && !pn_vkb_parts_off() && low_now) {
            if (!atomic_exchange(&g_pg_lowmem, 1)) VLOG("preparing shaders: MemAvailable %llu MiB, under %llu MiB (DM_VK_PSO_PREP_MIN_AVAIL_MB): stopped before program %u; the rest is prepared at the next start", (unsigned long long)av_now, (unsigned long long)fl, i);
        }
        if (i < g_pp_total && (atomic_load(&g_pp_skip) || atomic_load(&g_pg_lowmem) || pn_vkb_parts_off())) {
            uint32_t l = atomic_load(&g_pp_left);
            while (i < l && !atomic_compare_exchange_weak(&g_pp_left, &l, i)) {}
            i = g_pp_total;
        }
        atomic_store(&g_pp_cur[me], i < g_pp_total ? i : UINT32_MAX);
        pthread_mutex_unlock(&g_pp_claim_mu);
        if (i >= g_pp_total) {
            atomic_store(&g_pp_worker_done[me], 1);
            break;
        }
        uint64_t t0 = now_ns();
        uint64_t ph = lrec_hash(pp_rec(i));
        if (pn_prep_skip(ph)) { atomic_fetch_add(&g_pg_skipped, 1); atomic_fetch_add(&g_pw_processed, 1); continue; }
        pn_prep_slot(me, ph);
        int pm = prog_parts(pp_rec(i), 1);
        pn_prep_slot(me, 0);
        if (pn_prep_gone(me)) {
            atomic_store(&g_pp_worker_done[me], 1);
            return NULL;
        }   // given up while it compiled: the step went on without this thread
        if (pm) atomic_fetch_add(&g_pp_made, 1); else atomic_fetch_add(&g_pp_none, 1);
        uint64_t dpp = now_ns() - t0; if (pm && dpp < 3000000ull) atomic_fetch_add(&g_pp_quick, 1);   // under 3 ms: found in the driver's cache (a kept cache walked again)
        atomic_fetch_add(&g_pp_ns, dpp);
        atomic_fetch_add(&g_pw_processed, 1);
        atomic_fetch_add(&g_pp_done_since_purge, 1);
        atomic_fetch_add(&g_pp_done_since_recycle, 1);
        atomic_fetch_add(&g_pp_done_in_shard, 1);
        atomic_fetch_add(&g_pp_since_budget, 1);
        if (atomic_exchange(&g_pp_recycle_req[me], 0)) {
            atomic_store(&g_pp_cur[me], UINT32_MAX);
            atomic_store(&g_pp_worker_done[me], 1);
            return NULL;
        }
        if ((i & 15u) == 15u) {
            uint8_t th = vka_hal_live_thermal();
            uint32_t av = vka_hal_mem_avail_mb();
            if (th >= VKA_THERMAL_HOT || (av > 0u && av < 1536u)) usleep(20000);
        }
    }
    return NULL;
}
static void pp_mark(uint32_t upto) {   // the first upto programs of this step are in the cache
    uint32_t np = (uint32_t)g_npairs - g_pp_base_pairs;
    atomic_store(&g_pairs_done, g_pp_base_pairs + (upto < np ? upto : np));
    atomic_store(&g_learn_done, g_pp_base_learn + (upto < np ? 0 : upto - np));
}
static uint64_t pp_sample_shard_bytes(void) {
    uint64_t q = 0;
    pthread_rwlock_rdlock(&g_pcl_rw);
    VkPipelineCache act = g_pcl_active;
    if (act) {
        size_t sz = 0;
        if (!vk.vkGetPipelineCacheData(V.dev, act, &sz, NULL)) q = (uint64_t)sz;
    }
    pthread_rwlock_unlock(&g_pcl_rw);
    atomic_store(&g_pp_shard_bytes, q);
    uint64_t pk = atomic_load(&g_pp_peak_shard_bytes);
    while (q > pk && !atomic_compare_exchange_weak(&g_pp_peak_shard_bytes, &pk, q)) {}
    return q;
}
static uint32_t pp_compute_low_locked(int up) {
    pthread_mutex_lock(&g_pp_claim_mu);
    uint32_t low = atomic_load(&g_pp_next);
    if (low > g_pp_total) low = g_pp_total;
    for (int i = 0; i < up; i++) {
        uint32_t c = atomic_load(&g_pp_cur[i]);
        if (c != UINT32_MAX && !pn_prep_gone(i) && c < low) low = c;
    }
    pthread_mutex_unlock(&g_pp_claim_mu);
    return low;
}
static int pp_shard_flush(int up, int create_next, int mark_stamp, uint32_t fallback_low, uint32_t *out_persisted) {
    if (pn_prep_gone_any()) return 0;
    if (atomic_load(&g_pp_shard_failed)) {
        pthread_rwlock_wrlock(&g_pcl_rw);
        VkPipelineCache old = g_pcl_active;
        g_pcl_active = VK_NULL_HANDLE;
        pthread_rwlock_unlock(&g_pcl_rw);
        atomic_store(&g_pp_done_in_shard, 0);
        atomic_store(&g_pp_shard_bytes, 0);
        if (old) vk.vkDestroyPipelineCache(V.dev, old, NULL);
        return 0;
    }
    VkPipelineCache next = VK_NULL_HANDLE;
    if (create_next) {
        VkPipelineCacheCreateInfo ci = {VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO};
        if (vk.vkCreatePipelineCache(V.dev, &ci, NULL, &next) || !next) return 0;
    }
    if (pn_prep_gone_any()) {
        if (next) vk.vkDestroyPipelineCache(V.dev, next, NULL);
        return 0;
    }
    pthread_rwlock_wrlock(&g_pcl_rw);
    uint32_t flush_low = pp_compute_low_locked(up);
    uint32_t old_idx = g_pcl_active_idx;
    VkPipelineCache old = g_pcl_active;
    g_pcl_active = next;
    if (next) g_pcl_active_idx++;
    pthread_rwlock_unlock(&g_pcl_rw);
    atomic_store(&g_pp_done_in_shard, 0);
    atomic_store(&g_pp_shard_bytes, 0);
    int wrote_stamp = 0, shard_empty = 1, shard_cap_hit = 0;
    if (old) {
        size_t q = 0;
        VkResult gr = vk.vkGetPipelineCacheData(V.dev, old, &q, NULL);
        if (gr != VK_SUCCESS || q >= PL_MAX_BYTES) {
            shard_empty = 0;
            if (!pn_prep_gone_any()) {
                atomic_store(&g_pp_shard_failed, 1);
                atomic_store(&g_pg_lowmem, 1);
                VRED_ONCE("preparing shaders: shard %u size query failed or hit cap (VkResult %d, %zu bytes); stopping at last persisted watermark", g_pcl_shard_next, (int)gr, q);
            }
        } else if (q > 0) {
            shard_empty = 0;
            uint64_t pk = atomic_load(&g_pp_peak_shard_bytes);
            while ((uint64_t)q > pk && !atomic_compare_exchange_weak(&g_pp_peak_shard_bytes, &pk, (uint64_t)q)) {}
            uint32_t idx = g_pcl_shard_next;
            if (idx < PP_MAX_SHARDS) {
                void *d = NULL;
                size_t n = 0;
                gr = VK_INCOMPLETE;
                for (int tr = 0; tr < 3 && gr == VK_INCOMPLETE; tr++) {
                    size_t rq = 0;
                    if (vk.vkGetPipelineCacheData(V.dev, old, &rq, NULL) || !rq || rq >= PL_MAX_BYTES) { gr = VK_ERROR_UNKNOWN; break; }
                    n = rq + rq / 4;
                    free(d);
                    d = malloc(n);
                    if (!d) { gr = VK_ERROR_OUT_OF_HOST_MEMORY; break; }
                    gr = vk.vkGetPipelineCacheData(V.dev, old, &n, d);
                }
                if (gr == VK_SUCCESS && d && n > 0 && n < PL_MAX_BYTES) {
                    char spath[1200];
                    int n1 = snprintf(spath, sizeof spath, "%s.s%04u.bin", g_pcl_path, idx);
                    if (n1 >= 0 && n1 < (int)sizeof spath &&
                        pn_pso_write_whole(spath, d, n)) {
                        if (!pn_prep_gone_any() && !atomic_load(&g_pp_shard_failed)) {
                            int slot_idx = -1;
                            pthread_rwlock_wrlock(&g_pcl_rw);
                            if (g_nshards < PP_MAX_SHARDS) {
                                slot_idx = g_nshards++;
                                pp_shard_ent *e = &g_shards[slot_idx];
                                memset(e, 0, sizeof *e);
                                snprintf(e->path, sizeof e->path, "%s", spath);
                                e->bytes = n;
                            }
                            g_pcl_shard_next = idx + 1;
                            pthread_rwlock_unlock(&g_pcl_rw);
                            atomic_fetch_add(&g_pp_shards_flushed, 1);
                            uint32_t persisted = mark_stamp && fallback_low < flush_low ? fallback_low : flush_low;
                            pp_mark(persisted);
                            wrote_stamp = pcl_write_stamp();
                            if (wrote_stamp) {
                                if (slot_idx >= 0) pn_pso_shard_idx_op(g_pcl_path, 1 + slot_idx);
                                g_learn_main = atomic_load(&g_learn_done);
                                if (out_persisted && persisted > *out_persisted) *out_persisted = persisted;
                            }
                            VLOG("preparing shaders: flushed shard %u (%.1f MiB, up to program %u)", idx, (double)n / 1048576.0, persisted);
                        }
                    } else {
                        if (!pn_prep_gone_any()) {
                            atomic_store(&g_pp_shard_failed, 1);
                            atomic_store(&g_pg_lowmem, 1);
                            VRED_ONCE("preparing shaders: shard %u not written to %s; stopping at last persisted watermark", idx, n1 >= 0 ? spath : "(path error)");
                        }
                    }
                } else {
                    if (!pn_prep_gone_any()) {
                        atomic_store(&g_pp_shard_failed, 1);
                        atomic_store(&g_pg_lowmem, 1);
                        VRED_ONCE("preparing shaders: shard %u read failed (VkResult %d, %zu bytes); stopping at last persisted watermark", idx, (int)gr, n);
                    }
                }
                free(d);
            } else {
                shard_cap_hit = 1;
                if (!pn_prep_gone_any()) {
                    atomic_store(&g_pp_shard_failed, 1);
                    atomic_store(&g_pg_lowmem, 1);
                    VRED_ONCE("preparing shaders: shard count cap (%d) reached; stopping at last persisted watermark", PP_MAX_SHARDS);
                }
            }
        }
        if (shard_empty) {
            pthread_rwlock_wrlock(&g_pcl_rw);
            g_pcl_active_idx = (uint32_t)g_nshards;
            pn_pso_shard_idx_shift_pending((uint16_t)old_idx);
            pthread_rwlock_unlock(&g_pcl_rw);
        }
        vk.vkDestroyPipelineCache(V.dev, old, NULL);
    }
    if (mark_stamp && shard_empty && !shard_cap_hit && !wrote_stamp && !pn_prep_gone_any() && !atomic_load(&g_pp_shard_failed)) {
        pp_mark(fallback_low);
        wrote_stamp = pcl_write_stamp();
        if (wrote_stamp && out_persisted && fallback_low > *out_persisted) *out_persisted = fallback_low;
    }
    heap_purge();
    vka_shader_lib_advise_drop();
    atomic_fetch_add(&g_pp_purge_count, 1);
    return wrote_stamp;
}
static void pp_prepare(void) {
    if (!PSO_CFG_GET(pso_prep, 1) || PSO_CFG_GET(glslc_capture, false) || !vka_init()) return;
    pc_open();
    if (!pn_vkb_links() || !g_pcl_path[0]) return;
    if (vka_classic_rp()) { VLOG("preparing shaders: skipped under classic render passes (DM_VK_CLASSIC_RP=1)"); return; }
    g_pp_base_pairs = atomic_load(&g_pairs_done); g_pp_base_learn = atomic_load(&g_learn_done);
    g_pp_total = (uint32_t)(g_npairs - g_pp_base_pairs) + (uint32_t)(g_nlearn - g_pp_base_learn);
    if (!g_pp_total) return;
    pg_open();
    int cfg_threads = PSO_CFG_GET(pso_prep_threads, 4);
    int exp_threads = pn_env_get("DM_VK_PSO_PREP_THREADS") != NULL;
    int is_panvk = vka_hal_backend() == VKA_BACKEND_MALI_PANVK;
    int nt = pn_prep_threads(cfg_threads, exp_threads, vka_hal_mem_avail_mb(), PP_MAXT);   // (capped by memory unless set)
    uint64_t base_rss = rss_anon_mb();
    atomic_store(&g_pp_baseline_rss_mb, base_rss);
    atomic_store(&g_pp_peak_rss_mb, base_rss);
    atomic_store(&g_pp_purge_count, 0);
    atomic_store(&g_pp_recycle_count, 0);
    atomic_store(&g_pp_shards_flushed, 0);
    atomic_store(&g_pp_shard_failed, 0);
    atomic_store(&g_pp_done_since_purge, 0);
    atomic_store(&g_pp_done_since_recycle, 0);
    atomic_store(&g_pp_done_in_shard, 0);
    atomic_store(&g_pp_since_budget, 0);
    atomic_store(&g_pp_shard_bytes, 0);
    atomic_store(&g_pp_peak_shard_bytes, 0);
    PnPrepBudgetInput init_in = {
        .avail_mb = vka_hal_mem_avail_mb(),
        .total_ram_mb = pn_mem_total_mb_cached(),
        .rss_anon_mb = base_rss,
        .baseline_rss_mb = base_rss,
        .shard_bytes = 0,
        .min_avail_mb = atomic_load(&g_pg_floor),
        .configured_threads = cfg_threads,
        .current_target_threads = nt,
        .explicit_threads = (uint8_t)(exp_threads != 0),
        .is_panvk = (uint8_t)(is_panvk != 0),
        .skipped = (uint8_t)(atomic_load(&g_pp_skipped) != 0),
    };
    PnPrepBudgetDecision dec = pn_prep_budget_step(&init_in);
    if (dec.actions & PN_PREP_ACT_STOP) {
        VLOG("preparing shaders: skipped before start (MemAvailable %llu MiB < floor %u MiB)", (unsigned long long)init_in.avail_mb, dec.stop_floor_mb);
        return;
    }
    int tgt = dec.target_threads > 0 ? dec.target_threads : 1;
    if (tgt > nt) tgt = nt;
    atomic_store(&g_pp_target_threads, tgt);
    atomic_store(&g_pp_actions, dec.actions);
    vka_pwq_pause(&g_pw_quiesce);
    int quiesced = vka_pwq_wait_quiesced(&g_pw_quiesce, &g_pp_skip);
    int kept = pn_vkb_parts_kept();
    vka_shader_pp_allow_drop(!kept && quiesced && !pn_prep_gone_any());
    VkPipelineCacheCreateInfo aci = {VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO};
    VkPipelineCache act = VK_NULL_HANDLE;
    if (!vk.vkCreatePipelineCache(V.dev, &aci, NULL, &act)) {
        pthread_rwlock_wrlock(&g_pcl_rw);
        g_pcl_active = act;
        g_pcl_active_idx = (uint32_t)g_nshards;
        pthread_rwlock_unlock(&g_pcl_rw);
        atomic_store(&g_pp_shard_mode, 1);
    } else if (!g_pcl) {
        vka_shader_pp_allow_drop(0);
        vka_pwq_resume(&g_pw_quiesce);
        return;
    }
    uint64_t t0 = now_ns(), last_budget = t0, throttle_since = 0;
    int throttle_rounds = 0;
    VLOG("preparing shaders: the shader parts of %u programs (%u of the profile, %u set by the game in earlier runs) on %d threads (budget target %d, baseline RssAnon %llu MiB, floor %u MiB, max delta %u MiB%s), before the game starts",
         g_pp_total,
         (unsigned)(g_npairs - g_pp_base_pairs),
         (unsigned)(g_nlearn - g_pp_base_learn),
         nt,
         tgt,
         (unsigned long long)base_rss,
         dec.stop_floor_mb,
         dec.max_rss_delta_mb,
         atomic_load(&g_pp_shard_mode) ? ", sharded" : "");
    atomic_store(&g_pw_processed, 0); atomic_store(&g_pp_next, 0); atomic_store(&g_pw_start_total, (int)g_pp_total);
    pthread_t th[PP_MAXT];
    int alive[PP_MAXT] = {0};
    int up = 0;
    for (int i = 0; i < nt; i++) {
        atomic_store(&g_pp_cur[up], UINT32_MAX);
        atomic_store(&g_pp_recycle_req[up], 0);
        atomic_store(&g_pp_worker_done[up], 0);
        if (!pthread_create(&th[up], NULL, pp_main, (void *)(intptr_t)up)) { alive[up] = 1; up++; }
    }
    // Play anyway (g_pp_skip): a thread ends once the program it is at is made, and the step waits for that: a single large shader takes 40 s of it in Super
    // Mario Odyssey. Leaving that thread to finish beside the game's start was tried (2026-11-20): the game crashed in its own code in one of two starts.
    // Only a thread past DM_VK_PSO_PREP_STUCK_S is left so (pn_prep_gone: detached, its program left out, the shader modules then kept)
    if (!up) {
        VRED_ONCE("preparing shaders: no thread could be started: nothing prepared");
        vka_shader_pp_allow_drop(0);
        pp_shard_flush(0, 0, 0, 0, NULL);
        atomic_store(&g_pp_shard_mode, 0);
        vka_pwq_resume(&g_pw_quiesce);
        return;
    }
    uint32_t low = 0;   // the first program not known made (all threads given up: those after it were never started)
    uint32_t persisted_low = 0;
    int cur_target = tgt;
    while (up) {
        usleep(200000);
        int any_gone = 0;
        for (int i = 0; i < up; i++) {
            if (alive[i] && pn_prep_gone(i)) any_gone = 1;
        }
        if (any_gone) vka_shader_pp_allow_drop(0);
        low = pp_compute_low_locked(up);
        int stopping = atomic_load(&g_pp_skip) || atomic_load(&g_pg_lowmem) || pn_vkb_parts_off();
        for (int i = 0; i < up; i++) {
            if (alive[i] && atomic_load(&g_pp_worker_done[i]) && !pn_prep_gone(i)) {
                pthread_join(th[i], NULL);
                alive[i] = 0;
                if (!stopping && i < atomic_load(&g_pp_target_threads) && atomic_load(&g_pp_next) < g_pp_total) {
                    atomic_store(&g_pp_cur[i], UINT32_MAX);
                    atomic_store(&g_pp_worker_done[i], 0);
                    atomic_store(&g_pp_recycle_req[i], 0);
                    if (!pthread_create(&th[i], NULL, pp_main, (void *)(intptr_t)i)) {
                        alive[i] = 1;
                        atomic_fetch_add(&g_pp_recycle_count, 1);
                    }
                }
            } else if (!alive[i] && !stopping && i < cur_target && atomic_load(&g_pp_next) < g_pp_total) {
                atomic_store(&g_pp_cur[i], UINT32_MAX);
                atomic_store(&g_pp_worker_done[i], 0);
                atomic_store(&g_pp_recycle_req[i], 0);
                if (!pthread_create(&th[i], NULL, pp_main, (void *)(intptr_t)i)) {
                    alive[i] = 1;
                }
            }
        }
        int live = 0;
        for (int i = 0; i < up; i++) {
            uint32_t c = atomic_load(&g_pp_cur[i]);
            if (alive[i] && !pn_prep_gone(i) && (c != UINT32_MAX || (!stopping && atomic_load(&g_pp_next) < g_pp_total))) {
                live = 1;
                if (c != UINT32_MAX && c < low) low = c;
            } else if (alive[i] && c != UINT32_MAX && !pn_prep_gone(i) && c < low) {
                low = c;
            }
        }
        if (!live) break;
        if (atomic_load(&g_pp_skip) || pn_vkb_parts_off()) continue;   // (no more saves: the threads are ending)
        uint64_t now = now_ns();
        if (atomic_load(&g_pp_since_budget) >= 16 || now - last_budget >= 1000000000ull) {
            atomic_store(&g_pp_since_budget, 0);
            last_budget = now;
            uint64_t av = vka_hal_mem_avail_mb();
            uint64_t rss = rss_anon_mb();
            uint64_t pk = atomic_load(&g_pp_peak_rss_mb);
            while (rss > pk && !atomic_compare_exchange_weak(&g_pp_peak_rss_mb, &pk, rss)) {}
            uint64_t sb = atomic_load(&g_pp_shard_mode) && atomic_load(&g_pp_done_in_shard) > 0 ? pp_sample_shard_bytes() : atomic_load(&g_pp_shard_bytes);
            PnPrepBudgetInput in = {
                .avail_mb = av,
                .total_ram_mb = pn_mem_total_mb_cached(),
                .rss_anon_mb = rss,
                .baseline_rss_mb = base_rss,
                .shard_bytes = sb,
                .min_avail_mb = atomic_load(&g_pg_floor),
                .done_since_purge = atomic_load(&g_pp_done_since_purge),
                .done_since_recycle = atomic_load(&g_pp_done_since_recycle),
                .done_in_shard = atomic_load(&g_pp_done_in_shard),
                .configured_threads = cfg_threads,
                .current_target_threads = cur_target,
                .explicit_threads = (uint8_t)(exp_threads != 0),
                .is_panvk = (uint8_t)(is_panvk != 0),
                .skipped = (uint8_t)(atomic_load(&g_pp_skipped) != 0),
            };
            dec = pn_prep_budget_step(&in);
            cur_target = dec.target_threads;
            atomic_store(&g_pp_target_threads, cur_target);
            atomic_store(&g_pp_actions, dec.actions);
            if (dec.actions & PN_PREP_ACT_STOP) {
                if (!atomic_exchange(&g_pg_lowmem, 1))
                    VLOG("preparing shaders: budget stop at program %u (MemAvailable %llu MiB < %u MiB, RssAnon %llu MiB)", low, (unsigned long long)av, dec.stop_floor_mb, (unsigned long long)rss);
                continue;
            }
            int did_purge = 0;
            uint32_t in_sh = atomic_load(&g_pp_done_in_shard);
            int hard_flush = (dec.actions & (PN_PREP_ACT_THROTTLE_WAIT | PN_PREP_ACT_STOP)) != 0;
            if ((dec.actions & PN_PREP_ACT_FLUSH_SHARD) && atomic_load(&g_pp_shard_mode) && in_sh > 0 &&
                (hard_flush || in_sh >= 64 || sb >= (16ULL << 20))) {
                pp_shard_flush(up, 1, 0, low, &persisted_low);
                pl_save_learned();
                did_purge = 1;
            }
            if ((dec.actions & PN_PREP_ACT_DROP_MODS) && !kept && quiesced && !pn_prep_gone_any()) {
                vka_shader_drop_modules();
            }
            if (dec.actions & PN_PREP_ACT_PURGE_HEAP) {
                atomic_store(&g_pp_done_since_purge, 0);
                if (!did_purge) {
                    heap_purge();
                    vka_shader_lib_advise_drop();
                    atomic_fetch_add(&g_pp_purge_count, 1);
                }
            }
            if ((dec.actions & PN_PREP_ACT_RECYCLE_WORKER) && !pn_prep_gone_any()) {
                atomic_store(&g_pp_done_since_recycle, 0);
                for (int i = 0; i < up; i++) if (alive[i]) atomic_store(&g_pp_recycle_req[i], 1);
            }
            if (dec.actions & PN_PREP_ACT_THROTTLE_WAIT) {
                if (!throttle_since) throttle_since = now;
                throttle_rounds++;
                if (now - throttle_since >= 15000000000ull || throttle_rounds >= 15) {
                    if (!atomic_exchange(&g_pg_lowmem, 1))
                        VLOG("preparing shaders: RssAnon stayed at %llu MiB (baseline %llu, max delta %u) after %d throttle cycles: stopping cleanly at program %u", (unsigned long long)rss, (unsigned long long)base_rss, dec.max_rss_delta_mb, throttle_rounds, low);
                }
            } else {
                throttle_since = 0;
                throttle_rounds = 0;
            }
        }
    }
    for (int i = 0; i < up; i++) {   // (a thread given up is left to its driver call)
        if (!alive[i]) continue;
        if (pn_prep_gone(i)) pthread_detach(th[i]);
        else pthread_join(th[i], NULL);
    }
    vka_shader_pp_allow_drop(0);
    uint32_t made_to = atomic_load(&g_pp_left) < g_pp_total ? atomic_load(&g_pp_left) : g_pp_total;
    if (made_to > low) made_to = low;
    if (atomic_load(&g_pg_skipped)) VLOG("preparing shaders: %u program(s) left out (a run ended inside them)", (unsigned)atomic_load(&g_pg_skipped));
    if (pn_vkb_parts_off()) {
        if (atomic_load(&g_pp_shard_mode)) { atomic_store(&g_pp_shard_failed, 1); pp_shard_flush(up, 0, 0, made_to, &persisted_low); }
        atomic_store(&g_pp_shard_mode, 0);
        VLOG("preparing shaders: stopped at %u of %u programs (gpl disabled): monolithic pipelines will be used", made_to, g_pp_total);
    } else if (atomic_load(&g_pp_shard_mode)) {
        if (atomic_load(&g_pp_shard_failed)) made_to = persisted_low;
        pp_shard_flush(up, 0, 1, made_to, &persisted_low);
        pl_save_learned();
        atomic_store(&g_pp_shard_mode, 0);
        made_to = persisted_low;
    } else {
        pp_mark(made_to);
        pn_vkb_cache_alone(pcl_save_all);
    }
    if (!pn_vkb_parts_off() && made_to < g_pp_total) {
        const char *why = atomic_load(&g_pp_skip) ? "skipped" : atomic_load(&g_pg_lowmem) ? "budget/lowmem" : "incomplete";
        VLOG("preparing shaders: stopped at %u of %u programs (%s): the rest is prepared at the next start", made_to, g_pp_total, why);
    }
    // pause detached vk-prewarm workers during pp_prepare and wait only for any already-in-flight build
    // (at most one key on 1-slot Turnip, typically already 0), drop shader modules while quiesced, then resume prewarm
    quiesced = vka_pwq_wait_quiesced(&g_pw_quiesce, &g_pp_skip);
    kept = pn_vkb_parts_kept();
    size_t dropped = (kept || !quiesced || pn_prep_gone_any()) ? 0 : vka_shader_drop_modules();
    heap_purge();
    vka_shader_lib_advise_drop();
    atomic_fetch_add(&g_pp_purge_count, 1);
    vka_pwq_resume(&g_pw_quiesce);
    VLOG("preparing shaders: done, %u programs in %.1f s (%llu with their shader parts made, %llu of them in under 3 ms: found in the cache; %llu without: a shader the library lacks or the driver refused; %.0f ms of compiles over %d threads); "
         "%zu shader modules made for it dropped; budget: peak RssAnon %llu MiB (baseline %llu MiB), peak shard %.1f MiB, purges %llu, recycles %llu, shards %llu, final MemAvailable %llu MiB",
         g_pp_total,
         (now_ns() - t0) / 1e9,
         (unsigned long long)atomic_load(&g_pp_made),
         (unsigned long long)atomic_load(&g_pp_quick),
         (unsigned long long)atomic_load(&g_pp_none),
         atomic_load(&g_pp_ns) / 1e6,
         up,
         dropped,
         (unsigned long long)atomic_load(&g_pp_peak_rss_mb),
         (unsigned long long)base_rss,
         (double)atomic_load(&g_pp_peak_shard_bytes) / 1048576.0,
         (unsigned long long)atomic_load(&g_pp_purge_count),
         (unsigned long long)atomic_load(&g_pp_recycle_count),
         (unsigned long long)atomic_load(&g_pp_shards_flushed),
         (unsigned long long)vka_hal_mem_avail_mb());   // g_pp_quick
}
// The programs the game sets (nvnProgramSetShaders): one the lists lack is added to the learned list and its shader parts are compiled here, while no draw waits for
// a pipeline (the asynchronous queue is empty: Turnip compiles one at a time, and a draw's pipeline goes first)
typedef struct pf_job { struct pf_job *next; lrec r; } pf_job;
static pf_job *g_pf_head, **g_pf_tail = &g_pf_head; static pthread_mutex_t g_pf_mu = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t g_pf_cv = PTHREAD_COND_INITIALIZER;
static uint64_t pf_pace_us(uint64_t compile_ns, size_t rem) {
    uint64_t sl = (compile_ns / 1000) * (rem > 64 ? 4 : 3);
    uint64_t lo = rem > 64 ? 20000 : 5000, hi = rem > 64 ? 150000 : 100000;
    return sl < lo ? lo : sl > hi ? hi : sl;
}
static int pf_drain(void) {
    pthread_mutex_lock(&g_pf_mu);
    pf_job *head = g_pf_head; g_pf_head = NULL; g_pf_tail = &g_pf_head;
    pthread_mutex_unlock(&g_pf_mu);
    if (!head) return 0;
    while (!V.dev) usleep(50000);   // (a program set before the device is there)
    pc_open();
    // The depth mode the game runs with picks the vertex shaders' entry: parts prepared for the other one are of no use, so the lists are prepared again
    int dz = vka_depth_zero() != 0, was = atomic_exchange(&g_prep_depth_zero, dz);
    if ((was > 0) != dz) {   // (no run has said yet, -1: prog_parts prepared for near = -w, as for 0)
        atomic_store(&g_pairs_done, 0); atomic_store(&g_learn_done, 0); pn_vkb_parts_compiled(1);
        VLOG("shader parts: the game's depth mode (%s) is not the one they were prepared for: prepared again at the next start", dz ? "near = 0" : "near = -w");
    }
    // Record the whole burst into g_learn immediately so .programs2 never loses programs if the run ends early
    pthread_mutex_lock(&g_pl_mu);
    for (pf_job *j = head; j; ) {
        pf_job *nx = j->next;
        if (pl_add(lrec_hash(&j->r))) {
            if (g_nlearn == g_learn_cap) { size_t nc = g_learn_cap ? 2 * g_learn_cap : 1024; lrec *n = realloc(g_learn, nc * sizeof *n); if (n) { g_learn = n; g_learn_cap = nc; } }
            if (g_nlearn < g_learn_cap) { g_learn[g_nlearn++] = j->r; atomic_fetch_add(&g_pf_new, 1); }
        }
        free(j); j = nx;
    }
    pthread_mutex_unlock(&g_pl_mu);
    return 1;
}
static void pf_pace_sleep(uint64_t sl_us) {
    uint64_t end = now_ns() + sl_us * 1000ull;
    for (;;) {
        pf_drain();
        pause_point(1);
        uint64_t now = now_ns();
        if (now >= end) break;
        uint64_t rem_us = (end - now) / 1000;
        usleep((useconds_t)(rem_us > 10000 ? 10000 : rem_us ? rem_us : 1));
    }
}
static int pf_mode_now(void) { return pn_pso_prewarm_prefetch_mode_for_ram(PSO_LIVE_GET(pso_prefetch_mode, 1), pn_env_get("DM_VK_PSO_PREFETCH") != NULL, pn_mem_total_mb_cached()); }   // one rule for the wait and the work below, or pf_main spins on a phone with little memory
static void *pf_main(void *a) {
    (void)a; pthread_setname_np(pthread_self(), "vk-psopre"); vka_fp_host("vk-psopre");
    setpriority(PRIO_PROCESS, 0, 10);
    for (;;) {
        pause_point(1);
        pthread_mutex_lock(&g_pf_mu);
        while (!g_pf_head) {
            pthread_mutex_lock(&g_pl_mu); size_t nl = g_nlearn; pthread_mutex_unlock(&g_pl_mu);
            int do_prep = V.dev && pn_vkb_links() && (g_pcl || (atomic_load(&g_pcl_ig) && g_pcl_dt)) && !vka_classic_rp() && pf_mode_now();   // PEANUTS: no parts under classic render passes (#3127)
            if (do_prep && atomic_load(&g_learn_done) < nl) break;
            pthread_cond_wait(&g_pf_cv, &g_pf_mu);
        }
        pthread_mutex_unlock(&g_pf_mu);
        pf_drain();
        int pf_mode = pf_mode_now();
        if (!V.dev || !pn_vkb_links() || !(g_pcl || (atomic_load(&g_pcl_ig) && g_pcl_dt)) || vka_classic_rp() || !pf_mode) continue;   // PEANUTS: drained into the learned list above, compiled only with dynamic rendering (#3127)
        pthread_mutex_lock(&g_pl_mu); size_t nl = g_nlearn; pthread_mutex_unlock(&g_pl_mu);
        if (atomic_load(&g_learn_done) >= nl) continue;
        // Yield to frame misses, linked->optimized upgrades, and startup prewarm while continuing to drain nvnProgramSetShaders bursts
        while (atomic_load(&g_as_depth) > 0 || atomic_load(&g_opt_waiting) > 0 || atomic_load(&g_pw_running) > 0) {
            pf_drain();
            usleep(5000);
            pause_point(1);
        }
        pf_drain();
        lrec rec; int have = 0; uint32_t at = atomic_load(&g_learn_done);
        pthread_mutex_lock(&g_pl_mu);
        nl = g_nlearn;
        if (at < nl) { rec = g_learn[at]; have = 1; }
        pthread_mutex_unlock(&g_pl_mu);
        if (!have) continue;
        atomic_store_explicit(&g_pf_busy, 1, memory_order_release);
        uint64_t t0 = now_ns();
        int tok = gate_enter(0, 0);
        if (prog_parts(&rec, 0)) atomic_fetch_add(&g_pf_made, 1);
        pn_vkb_gate_leave(tok);
        atomic_store_explicit(&g_pf_busy, 0, memory_order_release);
        uint64_t dt = now_ns() - t0;
        atomic_fetch_add(&g_pf_ns, dt);
        if (atomic_load(&g_learn_done) == at) atomic_store(&g_learn_done, at + 1);
        pthread_mutex_lock(&g_pf_mu); int idle = !g_pf_head; pthread_mutex_unlock(&g_pf_mu);
        pthread_mutex_lock(&g_pl_mu); nl = g_nlearn; pthread_mutex_unlock(&g_pl_mu);
        if (idle && at + 1 >= nl) atomic_store(&g_pcl_due, 1);   // caught up: what it compiled is saved at the next save (vka_pso_save)
        else if (pf_mode == 1) pf_pace_sleep(pf_pace_us(dt, nl > at + 1 ? nl - (at + 1) : 0));
    }
    return NULL;
}
// From the game's threads (nvnProgramSetShaders): the program's stage keys, as made there. Nothing else is done on that thread (its stack is the game's)
static void pf_push(const lrec *r, int set) {
    static _Atomic int started;
    pf_job *j = calloc(1, sizeof *j); if (!j) return;
    j->r = *r;
    if (!atomic_exchange(&started, 1)) { pthread_t th; if (!pthread_create(&th, NULL, pf_main, NULL)) pthread_detach(th); else atomic_store(&started, 2); }
    if (atomic_load(&started) == 2) { free(j); return; }
    if (set) atomic_fetch_add(&g_pf_set, 1);
    pthread_mutex_lock(&g_pf_mu); *g_pf_tail = j; g_pf_tail = &j->next; pthread_cond_signal(&g_pf_cv); pthread_mutex_unlock(&g_pf_mu);
}
void vka_pso_prefetch(const uint8_t md[6][8], unsigned n) {
    if (!n || n > 6 || !prep_full()) return;
    lrec r; memset(&r, 0, sizeof r); memcpy(r.p.md, md, sizeof r.p.md); r.p.n = (uint8_t)n; r.p.samples = 1;
    pf_push(&r, 1);
}
// A draw whose shader parts the cache lacked (gfx_obtain): its program with the state its parts are keyed by goes into the learned list, so the next start prepares
// it (the vertex shader retyped for a mesh's integer vertex formats, retyped textures, patch control points, an alpha test, depth clamp, more samples). Not the kinds no record holds
// (outputs retyped by the targets' formats, a geometry claim)
static void pf_learn_draw(vka_shader *const sh[VKA_NSTAGE], const vka_gkey *k) {
    if (k->fs_variant >= VKA_FS_RETYPE || k->gs_fx) return;
    lrec r; memset(&r, 0, sizeof r);
    for (int st = 0; st < VKA_NSTAGE; st++) if (sh[st]) { if (r.p.n == 6) return; uint64_t kk = sh[st]->key; for (int b = 0; b < 8; b++) r.p.md[r.p.n][b] = (uint8_t)(kk >> (56 - 8 * b)); r.p.n++; }
    r.p.fs_variant = k->fs_variant; r.p.alpha_func = k->alpha_func; r.p.a2c = k->a2c; r.p.samples = k->samples ? k->samples : 1; r.p.depth_clamp = k->depth_clamp; r.p.poly_mode = k->poly_mode;
    r.p.pad = k->patch_cp;
    r.p.vin_u = k->vin_u; r.p.vin_s = k->vin_s;
    memcpy(r.tex_u, k->tex_u, sizeof r.tex_u); memcpy(r.tex_s, k->tex_s, sizeof r.tex_s);
    pf_push(&r, 0);
}
// On a line of its own beside the pipelines line (gpb_pso_line)
void vka_pso_prefetch_line(char *out, size_t n) {
    if (!n) return;
    out[0] = 0;
    PnVkbPipelineCounts c = counts();
    uint64_t q = atomic_load(&g_pf_set), ln = c.frame_links, un = atomic_load(&g_ln_unready);
    if (!q && !ln && !un) return;
    snprintf(out, n, "shader parts: %zu programs of the profile (%u prepared), %llu set by the game, %llu of them new to the lists (%llu compiled in the background, %.0f ms); "
             "pipelines linked on the frame path %llu (%.1f ms in all, longest %.2f ms), misses the cache had no parts for %llu; parts fetched from the cache %llu, not there %llu "
             "(%.1f ms in all, longest %.2f ms; missing: pre-rasterization %llu, fragment shader %llu); misses by the lists: program in none %llu, listed with another state %llu, "
             "listed as drawn %llu; pipeline states filled on the frame path %llu (%.1f ms in all, longest %.2f ms)",
             g_npairs, (unsigned)atomic_load(&g_pairs_done), (unsigned long long)q, (unsigned long long)atomic_load(&g_pf_new), (unsigned long long)atomic_load(&g_pf_made),
             atomic_load(&g_pf_ns) / 1e6, (unsigned long long)ln, c.frame_link_ns / 1e6, c.frame_link_max_ns / 1e6, (unsigned long long)un,
             (unsigned long long)c.fetched, (unsigned long long)c.missed, c.fetched_ns / 1e6, c.fetched_max_ns / 1e6,
             (unsigned long long)c.missed_vertex, (unsigned long long)c.missed_pixel,
             (unsigned long long)atomic_load(&g_mr_unlisted), (unsigned long long)atomic_load(&g_mr_state), (unsigned long long)atomic_load(&g_mr_listed),
             (unsigned long long)c.described, c.described_ns / 1e6, c.described_max_ns / 1e6);
}
// for the [longframe] line (vka_perf.c gpb_frame_extra), cumulative: the frame path's waits for kept-result draws' pipelines (vka_gfx_pipeline_now), the draws and
// dispatches skipped for a pipeline not made yet, and the pipeline states the frame path filled (with the shader modules made again)
void vka_pso_frame_waits(uint64_t *kept_ns, uint64_t *skips, uint64_t *fill_ns) {
    if (kept_ns) *kept_ns = atomic_load(&g_sp_ns);
    if (skips) *skips = atomic_load_explicit(&g_as_skips, memory_order_relaxed);
    if (fill_ns) *fill_ns = counts().described_ns;
}
static void ln_miss_note(vka_shader *const sh[VKA_NSTAGE], const vka_gkey *k) {
    // every miss by what the lists held (g_mr_*); the first 60 logged
    prec r; memset(&r, 0, sizeof r); r.samples = 1;
    for (int st = 0; st < VKA_NSTAGE; st++) if (sh[st] && r.n < 6) { uint64_t kk = sh[st]->key; for (int b = 0; b < 8; b++) r.md[r.n][b] = (uint8_t)(kk >> (56 - 8 * b)); r.n++; }
    uint64_t hh = prec_hash(&r); int known = 0; size_t nl = 0;
    pthread_mutex_lock(&g_pl_mu); nl = g_nlearn; if (g_pl_cap) for (size_t jj = hh & (g_pl_cap - 1); g_pl_set[jj]; jj = (jj + 1) & (g_pl_cap - 1)) if (g_pl_set[jj] == hh) { known = 1; break; } pthread_mutex_unlock(&g_pl_mu);
    uint64_t tx = 0; for (int i = 0; i < 5; i++) tx |= k->tex_u[i] | k->tex_s[i];
    int other = k->fs_variant || k->alpha_func || k->a2c || k->samples > 1 || k->depth_clamp || k->poly_mode || k->vin_u || k->vin_s || tx != 0 || k->patch_cp;
    atomic_fetch_add(!known ? &g_mr_unlisted : other ? &g_mr_state : &g_mr_listed, 1);
    uint64_t unready = atomic_fetch_add(&g_ln_unready, 1);
    if (!vka_classic_rp() && unready < 60) {   // (what the preparing step should have covered: the program, and the state its parts are keyed by)
        int pending = known && (atomic_load(&g_pairs_done) < g_npairs || atomic_load(&g_learn_done) < nl);
        VLOG("shader parts: not in the cache for vertex %016llx pixel %016llx (%u stages; program %s): variant %u alpha %u a2c %u samples %u clamp %u poly %u gl %u vin %x/%x tex %d gs %u",
             (unsigned long long)(sh[0] ? sh[0]->key : 0), (unsigned long long)(sh[1] ? sh[1]->key : 0), (unsigned)r.n,
             pending ? "in the lists, not yet prepared" : known ? "in the lists" : "not in the lists",
             k->fs_variant, k->alpha_func, k->a2c, k->samples, k->depth_clamp, k->poly_mode, k->gl_depth, k->vin_u, k->vin_s,
             (int)(tx != 0), k->gs_fx);
    }
}
// A pipeline a draw got: into the prewarm list (pw_note), and why it was not there
static void gfx_note(vka_shader *const sh[VKA_NSTAGE], const vka_gkey *k, size_t len, uint64_t t_make, int linked, const char *where) {
    int kind;
    vka_shader *s5[5];
    uint32_t klen = (uint32_t)(len - offsetof(gkey_full, k));
    pw_slots(sh, s5, &kind);
    pw_note(kind, s5, k, klen);
    pw_explain(kind, s5, k, klen, (now_ns() - t_make) / 1e6, linked, where);
}
// ... and into its entry; a linked one's optimized twin is queued
static void gfx_publish(gval *g, const PnVkbPipelineMade *o, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k) {
    pthread_mutex_lock(&g_mu);
    __atomic_store_n(&g->linked, (uint8_t)o->linked, __ATOMIC_RELEASE);
    __atomic_store_n(&g->p, (VkPipeline)o->pipeline, __ATOMIC_RELEASE);
    __atomic_store_n(&g->busy, 0, __ATOMIC_RELEASE);
    pthread_cond_broadcast(&g_busy_cv);
    pthread_mutex_unlock(&g_mu);
    if (o->linked) opt_queue(g, sh, lay, k);
}
static gval *gfx_obtain(const gkey_full *fk, uint64_t h, size_t len, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k, int prewarm, int *made) {
    *made = 0;
    int async = !prewarm && !sh[7] && as_threads() > 0;
    pthread_mutex_lock(&g_mu);
    gval *g = km_get(&g_gfx, fk, h);
    if (g) {
        if (!prewarm && g->swh) sw_used(g);   // Smoother next start: a pipeline made ahead from the list, used
        if (g->busy && (prewarm || async)) { pthread_mutex_unlock(&g_mu); return prewarm ? NULL : g; }
        if (g->busy) busy_wait(g);
        pthread_mutex_unlock(&g_mu);
        return g;
    }
    g = calloc(1, sizeof *g); if (!g) { pthread_mutex_unlock(&g_mu); return NULL; }   // (out of memory: no pipeline, the draw is skipped)
    g->busy = 1; g->pw = (uint8_t)(prewarm != 0); g->tid = prewarm ? gettid() : 0; km_put(&g_gfx, fk, h, g);
    if (prewarm) g->swh = t_sw_h;   // the record it is made from (Smoother next start)
    pthread_mutex_unlock(&g_mu);
    uint64_t t_make = now_ns();
    if (async) {
        pc_open();
        PnVkbPipelineMade o = make_gfx(PnVkbAsk_FrameTry, sh, lay, k);
        if (o.part_missing) {
            pf_learn_draw(sh, k);
            ln_miss_note(sh, k);
        }
        if (o.pipeline) {
            gfx_note(sh, k, len, t_make, o.linked, " on the frame path");
            gfx_publish(g, &o, sh, lay, k);
            *made = 1;
            return g;
        }
        as_queue(g, len, sh, lay, k, t_make);
        *made = 1;
        return g;
    }
    gfx_build(g, len, sh, lay, k, prewarm, 0, t_make);
    *made = 1;
    return g;
}
static void left_publish(gval *g, int frame) {   // a new entry left out: no pipeline, as one the driver refused, and whoever waits for it goes on
    pthread_mutex_lock(&g_mu);
    g->left = 1; __atomic_store_n(&g->busy, 0, __ATOMIC_RELEASE); pthread_cond_broadcast(&g_busy_cv);
    pthread_mutex_unlock(&g_mu);
    if (frame) g_last_pending = 2;
}
// A new entry g (busy) made and published. async: a frame-path miss made on a background thread (as_main): linked from parts like the frame path, its time not the frame's
static void gfx_build(gval *g, size_t len, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k, int prewarm, int async, uint64_t t_make) {
    pc_open();
    PnVkbPipelineMade o = make_gfx(prewarm ? PnVkbAsk_Prewarm : async ? PnVkbAsk_Background : PnVkbAsk_Frame, sh, lay, k);
    if (o.left_out) { left_publish(g, 0); return; }
    if (o.slow) vka_pso_save(2);   // saved within seconds, not at the next submission (see vka_pso_save)
    if (!prewarm) gfx_note(sh, k, len, t_make, o.linked, async ? " in the background" : " on the frame path");
    gfx_publish(g, &o, sh, lay, k);
}
// an asynchronous job before the gate (as_main): its parts from the maps or the caches only, then the link (0.02 ms), as the frame path tried at the miss. A part
// another job or the prefetch made while it was queued lets it skip the wait for the one background slot. 1 = made and published (linked; the optimized twin queued)
static int gfx_fetch_link(gval *g, size_t len, vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k, uint64_t t_make) {
    PnVkbPipelineMade o = make_gfx(PnVkbAsk_BackgroundTry, sh, lay, k);
    if (!o.pipeline) return 0;
    gfx_note(sh, k, len, t_make, 1, " in the background, from its parts");
    gfx_publish(g, &o, sh, lay, k);
    return 1;
}
static inline VkPipeline gval_use(gval *g) {
    g_last_pending = 0;
    if (!g) return VK_NULL_HANDLE;
    if (__atomic_load_n(&g->linked, __ATOMIC_ACQUIRE)) atomic_fetch_add_explicit(&g_hy_draws, 1, memory_order_relaxed);
    VkPipeline p = __atomic_load_n(&g->p, __ATOMIC_ACQUIRE);
    if (!p && __atomic_load_n(&g->busy, __ATOMIC_ACQUIRE)) { atomic_fetch_add_explicit(&g_as_skips, 1, memory_order_relaxed); g_last_pending = 1; }   // g_last_pending
    return p;
}
static gval *last_g;   // at file scope (was vka_gfx_pipeline's own): vka_gfx_pipeline_now makes the entry of the last lookup
VkPipeline vka_gfx_pipeline(vka_shader *const sh[VKA_NSTAGE], const vka_layout *lay, const vka_gkey *k) {
    static gkey_full fk, last;
    // With vertex input dynamic state the key's static vertex input (va, vb: two thirds of it) stays zero: only what comes before it is hashed and compared with the
    // previous draw's key (draws in a row often share their pipeline). The entry's pipeline is read at each draw: the optimized one replaces a linked one in place
    size_t len = k->vin_static ? sizeof fk : offsetof(gkey_full, k.va);
    memset(&fk, 0, len);   // (the rest stays zero: vin_static is the device's, the same for every key)
    memcpy(fk.sh, sh, sizeof fk.sh); fk.layout = lay->layout; memcpy(&fk.k, k, len - offsetof(gkey_full, k));
    if (last_g && !memcmp(&fk, &last, len)) return gval_use(last_g);
    int made;
    gval *g = gfx_obtain(&fk, fnv(&fk, len, 1469598103934665603ull), len, sh, lay, k, 0, &made);
    memcpy(&last, &fk, len); last_g = g;
    return gval_use(g);
}
// the pipeline of the last vka_gfx_pipeline call made now, on the frame path, when that call returned none because a background thread is to make it
// (DM_VK_PSO_ASYNC). For the draws whose result the game keeps (vka_psosync.h vkps_why, decided in vka_draw.c draw_body): skipped, they
// left Super Mario Odyssey black for a whole first run. The queued job is taken back from the asynchronous threads and built here as with DM_VK_PSO_ASYNC=0 (the
// cache-only try, then linked from parts); when a thread has it already, the frame waits for that build, the thread raised to the frame's priority meanwhile (as
// busy_wait does for a prewarm thread). The replay thread's only, as vka_gfx_pipeline. why: the VKPS_ reason; count, w, h: for the log (the first of each reason)
VkPipeline vka_gfx_pipeline_now(vka_shader *const sh[VKA_NSTAGE], int why, long long count, uint32_t w, uint32_t h) {
    gval *g = last_g;
    if (!g) return VK_NULL_HANDLE;
    if (!__atomic_load_n(&g->busy, __ATOMIC_ACQUIRE)) {   // made since, or the driver refused it
        VkPipeline p = __atomic_load_n(&g->p, __ATOMIC_ACQUIRE);
        if (!p) g_last_pending = 0;   // refused: a device skip, not a pending one
        return p;
    }
    if (why == PN_PSO_SYNC_BUDGET && pn_compile_busy()) return VK_NULL_HANDLE;   // still queued, still pending: the budget does not wait for another thread's compile
    atomic_fetch_sub_explicit(&g_as_skips, 1, memory_order_relaxed);   // (gval_use counted this draw as skipped)
    uint64_t hit0 = counts().cache_hits;
    uint64_t t0 = now_ns(); int waited = 0;
    pthread_mutex_lock(&g_as_mu);
    as_job **pp = &g_as_head; while (*pp && (*pp)->g != g) pp = &(*pp)->next;
    as_job *j = *pp;
    if (j) { *pp = j->next; if (g_as_tail == &j->next) g_as_tail = pp; }
    pthread_mutex_unlock(&g_as_mu);
    if (j) { atomic_fetch_sub(&g_as_depth, 1); gfx_build(g, j->len, j->sh, &j->lay, &j->k, 0, 0, j->t0); free(j); }
    else if (why == PN_PSO_SYNC_BUDGET) {   // a thread is making it already: the frame's budget does not wait for that build, the draw stays skipped (still pending)
        atomic_fetch_add_explicit(&g_as_skips, 1, memory_order_relaxed);
        return VK_NULL_HANDLE;
    } else {
        pthread_mutex_lock(&g_mu);
        if (g->busy) {
            waited = 1;
            if (g->tid > 0) { errno = 0; int me = getpriority(PRIO_PROCESS, 0); if (!(me == -1 && errno)) setpriority(PRIO_PROCESS, (id_t)g->tid, me); }
            while (g->busy) pthread_cond_wait(&g_busy_cv, &g_mu);
        }
        pthread_mutex_unlock(&g_mu);
    }
    uint64_t dns = now_ns() - t0;
    int cached = counts().cache_hits != hit0;
    int ri = why == PN_PSO_SYNC_SMALL ? 0 : why == PN_PSO_SYNC_BUDGET ? 2 : 1;
    uint64_t nth = atomic_fetch_add(&g_sp_n[ri], 1); atomic_fetch_add(&g_sp_ns, dns);
    if (cached) atomic_fetch_add(&g_sp_cached, 1);
    if (waited) atomic_fetch_add(&g_sp_waited, 1);
    VkPipeline p = __atomic_load_n(&g->p, __ATOMIC_ACQUIRE);
    g_last_pending = 0;   // made now (or refused): no longer a background thread's
    if (!nth) VLOG("asynchronous pipelines: a draw not skipped, its pipeline made on the frame path (%s; first of this kind): vertex %016llx pixel %016llx "
                   "geometry %016llx, %lld vertices or indices, target %ux%u, %.1f ms%s%s%s", pn_pso_sync_reason_name(why), (unsigned long long)(sh[0] ? sh[0]->key : 0),
                   (unsigned long long)(sh[1] ? sh[1]->key : 0), (unsigned long long)(sh[2] ? sh[2]->key : 0), count, w, h, dns / 1e6, cached ? ", from the pipeline cache" : "",
                   waited ? ", waited for a background thread that had it" : "", p ? "" : ", refused");
    return p;
}
// ---------- Compute pipelines ----------
typedef struct { vka_shader *cs; VkPipelineLayout layout; uint64_t umask, smask, fmask, h4mask, h2mask; } ckey;   // masks: storage images retyped for integer textures (vka_shader_img_module)   // fmask / h4mask / h2mask (vka_spv_img_floatize)
static kmap g_cs = {.klen = sizeof(ckey)};
// DM_VK_CS_ASYNC (live; default 1, effective only with DM_VK_PSO_ASYNC threads; 0 = the frame waits): a compute pipeline a dispatch needs and the map lacks is made on the
// asynchronous threads (as_main, the graphics misses' queue and its order: least predicted cost first, a .heavy shader last), its dispatches skipped until
// it is there, as the graphics misses' draws are. With pipelineCreationCacheControl the frame path first asks the pipeline cache alone (FAIL_ON_PIPELINE_COMPILE_REQUIRED):
// a pipeline an earlier run made costs no skip. Until 2026-11-15 compute pipelines were always made on the frame path: Ocarina of Time's effect shaders (3,587 compute
// programs in cs_effect.bin, too many to prewarm them all) took 3.5-4.4 s each on Qualcomm's driver the first time an effect appeared (9e52219432f52a98, the Deku Seed
// shot: a 3.7 s frame mid-play). A skipped dispatch leaves its outputs as they were: a particle effect is missing or frozen for those frames; work the game keeps (a
// buffer written once, indirect arguments) stays stale until dispatched again. Pipelines with retyped images (umask / smask) stay on the frame path (the base pipeline in
// their place would read the integer texels as floats)
// the compute lane (DM_VK_CS_LANE, default 2 threads). A dispatch's compute pipeline made in the background goes to a queue of its own, built by one thread outside the
// graphics gate, so one compute and the gate's graphics builds run at once. On Turnip the gate has one slot (pn_pso_gate_cap_default): Hyrule Warriors: Age of Calamity's
// retyped compute variants (1.5-2.4 s each, asynchronous since DM_VK_CS_ASYNC_RETYPE) held it while the draws' graphics pipelines queued behind them, 88,553 draws skipped
// and one waiting 16.6 s in its first battle without a seed (2026-11-21). The lane waits while the phone has less than DM_VK_CS_LANE mem=<MiB> (default 1024) available
static as_job *g_cq_head; static pthread_mutex_t g_cq_mu = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t g_cq_cv = PTHREAD_COND_INITIALIZER;
static _Atomic uint32_t g_cq_act;
static void *cq_main(void *a) {
    (void)a; pthread_setname_np(pthread_self(), "vk-cslane"); vka_fp_host("vk-cslane");
    setpriority(PRIO_PROCESS, 0, 10);
    uint32_t mem_mb = PSO_CFG_GET(cs_lane_mem_mb, 1024u);
    for (;;) {
        pause_point(0);
        pthread_mutex_lock(&g_cq_mu);
        while (!g_cq_head) pthread_cond_wait(&g_cq_cv, &g_cq_mu);
        as_job **pp = &g_cq_head; for (as_job **q = &g_cq_head; *q; q = &(*q)->next) if ((*q)->cost < (*pp)->cost) pp = q;   // the cheapest first
        as_job *j = *pp; *pp = j->next;
        pthread_mutex_unlock(&g_cq_mu);
        uint64_t w0 = now_ns();
        for (;;) {
            uint32_t act = atomic_load(&g_cq_act);
            uint32_t wu = pn_pso_cs_lane_wait_us(mem_mb, vka_hal_mem_avail_mb(), act, (now_ns() - w0) / 1000000ull);
            if (!wu && atomic_compare_exchange_weak(&g_cq_act, &act, act + 1)) break;
            if (wu) { usleep(wu); pause_point(0); }
        }
        pthread_mutex_lock(&g_mu); j->g->tid = gettid(); pthread_mutex_unlock(&g_mu);
        uint64_t t0 = now_ns();
        cs_build(j->g, j->sh[5], &j->lay, j->um | j->sm | j->fm ? vka_shader_img_module(j->sh[5], j->um, j->sm, j->fm, j->h4, j->h2) : vka_shader_cs_module(j->sh[5]), j->um, j->sm, j->fm, j->h4, j->h2, 0, 1);   // fmask / h4mask / h2mask (vka_spv_img_floatize)
        atomic_fetch_sub(&g_cq_act, 1);
        setpriority(PRIO_PROCESS, 0, 10);
        uint64_t t1 = now_ns(), lat = t1 - j->t0, cur = atomic_load(&g_as_lat_max_ns);
        while (lat > cur && !atomic_compare_exchange_weak(&g_as_lat_max_ns, &cur, lat)) {}
        atomic_fetch_add(&g_as_ns, t1 - t0); atomic_fetch_add(&g_as_made, 1); atomic_fetch_sub(&g_as_depth, 1);
        free(j);
    }
    return NULL;
}
static int g_cq_up;
// DM_VK_CS_LANE=<n>: the lane's threads (2 by default, at most 2; 0 = no lane, compute through the graphics queue as before). AoC without a seed: longest wait 15.4 s on one, 8.1-8.5 s on two
static void cq_start(void) {
    int n = PSO_CFG_GET(cs_lane, 2); n = n > 2 ? 2 : n;
    for (int i = 0; i < n; i++) { pthread_t th; if (!pthread_create(&th, NULL, cq_main, NULL)) { pthread_detach(th); g_cq_up++; } }
    if (!g_cq_up) VRED("compute lane: no thread; compute pipelines go through the graphics queue"); else VLOG("compute lane: %d thread%s beside the graphics gate (DM_VK_CS_LANE)", g_cq_up, g_cq_up > 1 ? "s" : "");
}
static int cq_on(void) { static int on = -1; if (on < 0) on = PSO_CFG_GET(cs_lane, 2) != 0; return on; }
// PEANUTS end
static int cs_async_on(void) { return PSO_LIVE_GET(cs_async, true) && as_threads() > 0; }
static void cs_queue(gval *g, vka_shader *cs, const vka_layout *lay, VkShaderModule csm, uint64_t um, uint64_t sm, uint64_t fm, uint64_t h4, uint64_t h2) {   // PEANUTS: csm, um, sm
    as_job *j = calloc(1, sizeof *j);
    if (!j) { cs_build(g, cs, lay, csm, um, sm, fm, h4, h2, 0, 0); return; }   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    j->g = g; j->sh[5] = cs; j->lay = *lay; j->t0 = now_ns(); j->cost = as_cost(j->sh); j->cs = 1; j->um = um; j->sm = sm; j->fm = fm; j->h4 = h4; j->h2 = h2;
    int d = atomic_fetch_add(&g_as_depth, 1) + 1, m = atomic_load(&g_as_depth_max);
    while (d > m && !atomic_compare_exchange_weak(&g_as_depth_max, &m, d)) {}
    atomic_fetch_add(&g_as_queued, 1);
    if (cq_on()) {   // the compute lane
        static pthread_once_t once = PTHREAD_ONCE_INIT; pthread_once(&once, cq_start);
        if (g_cq_up) {
        pthread_mutex_lock(&g_cq_mu); j->next = g_cq_head; g_cq_head = j; pthread_cond_signal(&g_cq_cv); pthread_mutex_unlock(&g_cq_mu);
        return;
        }
    }
    pthread_mutex_lock(&g_as_mu); *g_as_tail = j; g_as_tail = &j->next; pthread_cond_signal(&g_as_cv); pthread_mutex_unlock(&g_as_mu);
}
// A compute pipeline the frame path made, into the prewarm list: no masks (klen 0), the integer retype's {umask, smask} (16), or with float images all five (40)
static void cs_note(vka_shader *cs, uint64_t um, uint64_t sm, uint64_t fm, uint64_t h4, uint64_t h2) {
    vka_shader *s5[5] = {cs, NULL, NULL, NULL, NULL}; uint64_t m[5] = {um, sm, fm, h4, h2};
    pw_note(PN_PREWARM_COMPUTE, s5, m, fm ? 40 : um | sm ? 16 : 0);
}
static PnVkbPipelineMade make_cs(PnVkbAsk ask, const vka_shader *cs, const vka_layout *lay, VkShaderModule csm, uint64_t um, uint64_t sm, uint64_t fm, uint64_t h4, uint64_t h2) {
    uint64_t masks[5] = {um, sm, fm, h4, h2};
    PnVkbPipelineMade o;
    pn_vkb_make_compute(ask, (const PnVkbPipelineShader *)cs, (uint64_t)lay->layout, (uint64_t)csm, masks, &o);
    return o;
}
static void cs_publish(gval *g, const PnVkbPipelineMade *o) {
    pthread_mutex_lock(&g_mu);
    __atomic_store_n(&g->p, (VkPipeline)o->pipeline, __ATOMIC_RELEASE);
    __atomic_store_n(&g->busy, 0, __ATOMIC_RELEASE);
    pthread_cond_broadcast(&g_busy_cv);
    pthread_mutex_unlock(&g_mu);
}
static VkPipeline cs_obtain(vka_shader *cs, const vka_layout *lay, int prewarm, int *made, uint64_t umask, uint64_t smask, uint64_t fmask, uint64_t h4mask, uint64_t h2mask, int frame) {   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    *made = 0;
    if (PSO_LIVE_GET(skip_ndve, true) && vka_is_ndve_key(cs->key)) return VK_NULL_HANDLE;
    VkShaderModule csm = umask | smask | fmask ? vka_shader_img_module(cs, umask, smask, fmask, h4mask, h2mask) : vka_shader_cs_module(cs);   // PEANUTS: fmask / h4mask / h2mask (vka_spv_img_floatize)
    if (!csm) return VK_NULL_HANDLE;   // (a retyped module that cannot be made: the caller takes the base pipeline)
    ckey k; memset(&k, 0, sizeof k); k.cs = cs; k.layout = lay->layout; k.umask = umask; k.smask = smask; k.fmask = fmask; k.h4mask = h4mask; k.h2mask = h2mask;   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    uint64_t h = fnv(&k, sizeof k, 1469598103934665603ull);
    // a retyped variant too (DM_VK_CS_ASYNC_RETYPE, default 1): its dispatch is skipped while it is made (vka_draw.c img_retype answers no pipeline then, not the
    // base one, which would read the integer texels as floats). Before 2026-11-21 it was made on the frame path: Hyrule Warriors: Age of Calamity's seven heavy compute
    // shaders froze its first battle for 1.3-2.4 s each on a first launch without a seed
    int async = frame && !prewarm && (!(umask | smask | fmask) || PSO_LIVE_GET(cs_async_retype, true)) && cs_async_on();   // (a variant with float images too: vka_spv_img_floatize, its job and prewarm record carry the five masks)
    pthread_mutex_lock(&g_mu);
    gval *g = km_get(&g_cs, &k, h);
    if (g) {
        if (!prewarm && g->swh) sw_used(g);   // Smoother next start: a pipeline made ahead from the list, used
        if (g->busy && (prewarm || async)) {   // (a frame dispatch: skipped while another thread makes it)
            pthread_mutex_unlock(&g_mu);
            if (async) atomic_fetch_add_explicit(&g_as_skips, 1, memory_order_relaxed);
            if (async) g_last_pending = 1;
            return VK_NULL_HANDLE;
        }
        if (g->busy) busy_wait(g);
        if (g->left && frame) g_last_pending = 2;
        VkPipeline p = g->p; pthread_mutex_unlock(&g_mu); return p;
    }
    g = calloc(1, sizeof *g); if (!g) { pthread_mutex_unlock(&g_mu); return VK_NULL_HANDLE; }   // (out of memory: no pipeline, the dispatch is skipped)
    g->busy = 1; g->pw = (uint8_t)(prewarm != 0); g->tid = prewarm ? gettid() : 0; km_put(&g_cs, &k, h, g);
    if (prewarm) g->swh = t_sw_h;   // the record it is made from (Smoother next start)
    pthread_mutex_unlock(&g_mu);
    *made = 1;
    if (async) {
        pc_open();
        PnVkbPipelineMade o = make_cs(PnVkbAsk_FrameTry, cs, lay, csm, umask, smask, fmask, h4mask, h2mask);
        if (o.left_out) { left_publish(g, 1); return VK_NULL_HANDLE; }
        if (o.pipeline) {
            cs_publish(g, &o);
            cs_note(cs, umask, smask, fmask, h4mask, h2mask);
            return (VkPipeline)o.pipeline;
        }
        cs_queue(g, cs, lay, csm, umask, smask, fmask, h4mask, h2mask);
        g_last_pending = 1;
        atomic_fetch_add_explicit(&g_as_skips, 1, memory_order_relaxed);
        return VK_NULL_HANDLE;
    }
    cs_build(g, cs, lay, csm, umask, smask, fmask, h4mask, h2mask, prewarm, 0);   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    return __atomic_load_n(&g->p, __ATOMIC_ACQUIRE);
}
// A new compute entry g (busy) made and published. async: a frame-path miss made on an asynchronous thread (cs_queue), its time not the frame's
static void cs_build(gval *g, vka_shader *cs, const vka_layout *lay, VkShaderModule csm, uint64_t umask, uint64_t smask, uint64_t fmask, uint64_t h4mask, uint64_t h2mask, int prewarm, int async) {   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    pc_open();
    PnVkbPipelineMade o = make_cs(prewarm ? PnVkbAsk_Prewarm : async ? PnVkbAsk_Background : PnVkbAsk_Frame, cs, lay, csm, umask, smask, fmask, h4mask, h2mask);
    if (o.left_out) { left_publish(g, !prewarm && !async); return; }
    cs_publish(g, &o);
    // (noted before the save, so the save that follows a long one has its key)
    if (!prewarm && !o.too_large && !(umask | smask | fmask)) cs_note(cs, 0, 0, 0, 0, 0);   // (one not made stays out of the prewarm list)
    // a retyped variant (integer images bound) as a record with its masks: before, it never reached the list, so no seed made it ahead and every first start built it
    // on the frame path (Hyrule Warriors: Age of Calamity: 7 programs, 0.8-3.9 s each, ~15 s of frozen frames at its first battle) while the prewarm made the base variant no draw used
    // A variant with float images (vka_spv_img_floatize) as a record of klen 40 with its five masks; an older host skips it
    if (!prewarm && (umask | smask | fmask) && o.pipeline) cs_note(cs, umask, smask, fmask, h4mask, h2mask);
    if (o.slow) vka_pso_save(2);
}
VkPipeline vka_cs_pipeline(vka_shader *cs, const vka_layout *lay) { int made; return cs_obtain(cs, lay, 0, &made, 0, 0, 0, 0, 0, 0); }   // fmask / h4mask / h2mask (vka_spv_img_floatize)
VkPipeline vka_cs_pipeline_frame(vka_shader *cs, const vka_layout *lay) {   // g_last_pending, from the skips cs_obtain counted for this dispatch
    return vka_cs_pipeline_img(cs, lay, 0, 0, 0, 0, 0);   // fmask / h4mask / h2mask (vka_spv_img_floatize)
}
VkPipeline vka_cs_pipeline_img(vka_shader *cs, const vka_layout *lay, uint64_t umask, uint64_t smask, uint64_t fmask, uint64_t h4mask, uint64_t h2mask) {   // a dispatch's (frame 1): g_last_pending as vka_cs_pipeline_frame
    int made;
    g_last_pending = 0;   // (cs_obtain sets it)
    VkPipeline p = cs_obtain(cs, lay, 0, &made, umask, smask, fmask, h4mask, h2mask, 1);   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    return p;
}
