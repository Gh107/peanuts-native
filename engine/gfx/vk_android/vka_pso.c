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
#include "../../include/pn_memory.h"
#include "vka_memu_abi.h"
#include "vka_gkey.h"
#include "vk_prewarm_seed.h"   // the profile's seed list (games/<id>/vk_prewarm.bin; games/game.py seed): dm_vk_prewarm_seed, dm_vk_prewarm_seed_len (0: none)
#include "../nvn/nvn_gpu.h"
#include "../nvn/dmsh_chain_vk.h"   // DMSH_VK_CHAIN: the translator's version, in the compile guard's stamp
#include <string.h>
#include <stddef.h>
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define PSO_CFG_GET(field, def) ({ const struct PnEngineConfig *c_ = vka_rt_cfg(); c_ ? c_->pso.field : (def); })
#define PSO_LIVE_GET(field, def) ({ const struct PnLiveControls *l_ = vka_rt_live(); l_ ? atomic_load_explicit(&l_->field, memory_order_relaxed) : (def); })
#else
#define PSO_CFG_GET(field, def) (def)
#define PSO_LIVE_GET(field, def) (def)
#endif
// What the rest of it, crates/rt-vk-backend/src/diag/host/replay_pipelines.rs, is told of the device and the profile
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
#define SHADER_AT(f, g) (offsetof(PnVkbPipelineShader, f) == offsetof(vka_shader, g))
_Static_assert(SHADER_AT(shader, key) && SHADER_AT(modules, modules) && SHADER_AT(atomics, tbuf_ssbo_mask) && SHADER_AT(claims, gs_fx), "PnVkbPipelineShader is the first part of a vka_shader");
#undef SHADER_AT
_Static_assert(VKA_BACKEND_MALI_PANVK == 3 && VKA_THERMAL_HOT == 2, "replay_pipelines.rs");
void vka_pso_layout_device(PnVkbLayoutDevice *o);
void vka_pso_layout_device(PnVkbLayoutDevice *o) {
    vka_tex_bindless_ready();   // the layout holds the pool's sets: made first (vka_tex.c)
    const PnBackendDefaults *def = vka_hal_defaults();
    PnVkbLayoutDevice d = {
        .device = V.dev, .create_set = (void *)vk.vkCreateDescriptorSetLayout, .create_layout = (void *)vk.vkCreatePipelineLayout,
        .pool = (uint64_t)vka_bindless_layout(), .report = (uint64_t)vka_pfb_layout(), .push_most = V.push_desc ? V.max_push : 0, .push = PSO_LIVE_GET(push_desc, -1),
        .push_broken = def->push_desc_force_off, .push_profile_off = DM_GAME_PUSH_DESC_QCOM_OLD_OFF && def->push_desc_profile_off, .repeat = (uint32_t)vka_red_repeat(),
    };
    *o = d;
}
static uint64_t cache_now(void) { return now_ns(); }
static void cache_thread(const char *name) { vka_fp_host(name); }
static uint32_t cache_list_keep(void) { return PSO_LIVE_GET(prewarm_keep, 16384u); }
static void pool_layouts(uint64_t *pool, uint64_t *report) {
    *pool = (uint64_t)vka_bindless_layout();
    *report = (uint64_t)vka_pfb_layout();
}
void vka_pso_device(PnVkbPipelineHost *o);
void vka_pso_device(PnVkbPipelineHost *o) {
#define ENTRY(f) (void *const *)&vk.f
    *o = (PnVkbPipelineHost){
        .device = V.dev, .physical = V.pd, .create_graphics = ENTRY(vkCreateGraphicsPipelines), .create_compute = ENTRY(vkCreateComputePipelines),
        .destroy = ENTRY(vkDestroyPipeline), .create_layout = ENTRY(vkCreatePipelineLayout), .destroy_layout = ENTRY(vkDestroyPipelineLayout),
        .format_properties = ENTRY(vkGetPhysicalDeviceFormatProperties), .parts = V.gpl, .cache_control = V.cache_ctl, .depth_clamp = V.depth_clamp, .feedback_loop = V.fb_loop,
        .shared_memory = V.props.limits.maxComputeSharedMemorySize, .repeat = (uint32_t)vka_red_repeat(), .now = cache_now, .thread = cache_thread, .pool_layouts = pool_layouts,
        .ahead = {.captures = V.xfb != 0, .mesh_compute = V.memu != 0, .static_input = !V.vin_dyn, .divisor = V.divisor != 0, .bindings = V.max_vin_bindings},
    };
#undef ENTRY
}
void vka_pso_astc_prewarm(void);
void vka_pso_astc_prewarm(void) { if (V.astc_4x4 && vka_hal_bcn_astc()) pn_vkb_astc_prewarm(); }
void crash_set_compile_note(void (*fn)(int sig, uint64_t pc, uint64_t lr));
void crash_set_wait_dump(void (*fn)(void));
const char *vka_pso_list(void);   // replay_pipelines.rs: the prewarm list's file
void vka_pso_parts_open(void);
uint64_t vka_pso_open(void);
// Once, with the pipelines open: the cache (its file, its stamp and the saves are crates/rt-vk-backend/src/pipeline/cache.rs) and all that is beside it
uint64_t vka_pso_open(void) {
    const char *e = vka_rt_str(PnConfigStrId_Pcache), *t = vka_rt_str(PnConfigStrId_Temp), *home = vka_rt_str(PnConfigStrId_Home);
    PnVkbCacheHost h = {
        .device = V.dev, .create = (void *)vk.vkCreatePipelineCache, .data = (void *)vk.vkGetPipelineCacheData, .merge = (void *)vk.vkMergePipelineCaches,
        .destroy = (void *)vk.vkDestroyPipelineCache, .vendor = V.props.vendorID, .device_id = V.props.deviceID,
        .file = e, .folder = t && *t ? t : home, .driver = vka_driver_tag(), .generation = VKA_PCACHE_GEN, .off = PSO_CFG_GET(pcache_disabled, false) || (e && !strcmp(e, "0")),
        .guest_fp = vka_fp_guest() != 0, .keep = PSO_CFG_GET(pcache_keep_pct, 50), .made = pn_vkb_pipelines_made(), .library = vka_shader_lib_id,
        .list_keep = cache_list_keep, .now = cache_now, .thread = cache_thread,
    };
    memcpy(h.uuid, V.props.pipelineCacheUUID, sizeof h.uuid);
    pn_vkb_cache_open(&h);
    PnCompileDriver cd = {.name = V.props.deviceName, .chain = DMSH_VK_CHAIN, .uuid = V.props.pipelineCacheUUID, .library = vka_shader_lib_id(), .vendor = V.props.vendorID,
        .device = V.props.deviceID, .version = V.props.driverVersion, .hook = dm_fault_hook_register, .entry = (const void *)vk.vkGetDeviceProcAddr(V.dev, "vkCreateGraphicsPipelines")};   // entry: the driver's own, the table may hold a wrapper of ours
    pn_compile_open(pn_vkb_cache_path(), PSO_CFG_GET(pso_prep_guard, true), &cd);   // before any thread compiles
    crash_set_compile_note(pn_compile_crashed);
    crash_set_wait_dump(pn_vkb_builds_dump);
    if (pn_guard_open(t, home, V.props.vendorID, V.props.deviceID, V.props.driverVersion, vka_driver_tag(), PSO_CFG_GET(adapt, 0))) VRED("%s", pn_guard_line());
    size_t n = 0;
    uint64_t cache = pn_vkb_cache_read(&n);
    vka_pso_parts_open();
    pn_prewarm_learning(PSO_CFG_GET(shaderwatch, false));
    PnPrewarmHost ph = {
        .list = vka_pso_list(), .driver = vka_driver_tag(), .seed = dm_vk_prewarm_seed, .seed_len = dm_vk_prewarm_seed_len, .use_seed = PSO_CFG_GET(prewarm_seed, true),
        .library = pn_vkb_cache_library(), .cache = pn_vkb_cache_identity(), .warm = n != 0, .pick = true,
        .static_input = !V.vin_dyn, .mesh_compute = V.memu != 0, .repeat = (uint32_t)vka_red_repeat(),
    };
    pn_prewarm_open(&ph);
    pn_vkb_cache_start();
    pn_vkb_ahead_start(!n && cache && *pn_vkb_cache_path());
    return cache;
}
void vka_pso_profile(PnVkbProgramsHost *o);
void vka_pso_profile(PnVkbProgramsHost *o) {
    *o = (PnVkbProgramsHost){
        .seed = dm_vk_prewarm_seed, .seed_len = dm_vk_prewarm_seed_len, .depth_mode = DM_GAME_DEPTH_MODE, .total_mb = pn_mem_total_mb_cached(),
    };
}
