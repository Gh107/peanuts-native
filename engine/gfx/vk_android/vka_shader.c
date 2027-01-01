// What the shaders of the Vulkan replay (crates/rt-vk-backend/src/diag/host/replay_shaders.rs) are told of the device and the game's profile, whose values are C macros
#include "vka.h"
#include "../nvn/dmsh_chain.h"
#include "../nvn/dmsh_chain_vk.h"
#include "game_profile.h"
#include "../../include/pn_pso.h"
#include "../../include/pn_vk_backend.h"
#include "vka_hal.h"
#include <string.h>
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define SHADER_CFG_GET(field, def) ({ const struct PnEngineConfig *c_ = vka_rt_cfg(); c_ ? c_->shader.field : (def); })
#else
#define SHADER_CFG_GET(field, def) (def)
#endif
enum {
    SHADER_STR_SHLIB_MODS,
    SHADER_STR_SHLIB,
};
static inline const char *shader_str(int which) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    switch (which) {
    case SHADER_STR_SHLIB_MODS: return vka_rt_str(PnConfigStrId_ShlibMods);
    case SHADER_STR_SHLIB: return vka_rt_str(PnConfigStrId_Shlib);
    default: return NULL;
    }
#else
    (void)which;
    return NULL;
#endif
}

// The words of every module come from crates/rt-pso/src/module: the library's, made ready for this device (how its subgroup operations run, what the driver needs worked around), and
// the variant asked for. The device, the switches and the profile are handed over once (module_open)
static void module_log(const char *line) { VLOG("%s", line); }
static void module_red(const char *line) { VRED("%s", line); }
static uint32_t module_pool(bool *reads) {   // made first where a prewarm's or preparing step's module is read before the first frame
    vka_tex_bindless_ready();
    *reads = vka_tex_pfb_flags() != 0;
    return vka_bindless_tex_slots();
}
static void module_table(void *record) { pn_pso_vka_tabpool_record(record); }
static void module_open(void) {
#ifdef DM_RUNTIME_PROFILE   // the generic host reads the profile's own lists instead of static const ones initialized from the macros
    const uint64_t *one_lane = g_profile.subgroup_one_lane, *centroid = g_profile.centroid_input;
#else
    static const uint64_t one_lane[] = DM_GAME_SUBGROUP_ONE_LANE;
    static const uint64_t centroid[] = DM_GAME_CENTROID_INPUT;
#endif
    PnModuleHost h = {
        .subgroup_size = V.subgroup_size, .subgroup_min = V.subgroup_min, .subgroup_max = V.subgroup_max,
        .subgroup_stages = V.subgroup_stages, .subgroup_req_stages = V.subgroup_req_stages, .subgroup_ops = V.subgroup_ops,
        .shared_memory = V.props.limits.maxComputeSharedMemorySize, .geometry = V.geom != 0, .tessellation = V.tess != 0,
        .task = V.task != 0, .mesh = V.mesh != 0, .mesh_compute = V.memu != 0, .compute_invocations = V.props.limits.maxComputeWorkGroupInvocations,
        .task_invocations = V.task_inv, .mesh_invocations = V.mesh_inv,
        .texel_atomics = (vka_hal_quirks() & PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP) != 0,
        .defaults = vka_hal_defaults(),
        .one_lane = one_lane, .one_lane_count = DM_GAME_NSUBGROUP_ONE_LANE, .centroid = centroid, .centroid_count = DM_GAME_NCENTROID_INPUT,
        .decode = ZSTD_decompress, .pool = module_pool, .table_record = module_table, .flat_inputs = pn_pso_memu_fs_flat, .capture = vka_tf_words,
        .log = module_log, .red = module_red,
    };
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    h.cfg = vka_rt_cfg();
#endif
    pn_module_open(&h);
}
int vka_shader_lib_open(void);   // for replay_shaders.rs: the libraries opened at the first call, with what they must be made with; 0 = nothing to play, for the whole run
int vka_shader_lib_open(void) {
    PnPlayedSource from = {
        .folder = dm_module_dir(), .file = shader_str(SHADER_STR_SHLIB), .mods = shader_str(SHADER_STR_SHLIB_MODS),
        .chain = DMSH_CHAIN, .vk_chain = DMSH_VK_CHAIN, .abi = DMSH_VK_ABI, .game = DM_GAME_ID, .compat = vka_abi_compat_of, .buffer_align = V.sb_align,
    };
    return pn_played_open(&from);
}
static bool shader_scaled(void) { return vka_rs_on() != 0; }
static bool shader_constants(const uint8_t *bytes, uint64_t n, PnVkbConstants *out) {   // a shader's c1 bytes: a uniform buffer of their own
    vka_span *o = (vka_span *)out;
    if (!vka_static(n, V.ub_align, o)) return false;
    memcpy(o->ptr, bytes, n);
    return true;
}
// vka_dev.c, once the device's functions are loaded and its limits known, before any module is made: what the modules' words depend on, and the replay's own module functions
// (crates/rt-vk-backend/src/pipeline/driver.rs: pool reads reported, early kills made demotes, 64-bit addresses lowered) over the table's
void vka_shader_open(int has_int64) {
    module_open();
    int fold = SHADER_CFG_GET(fold, 1);
    if (!V.clip_dist) fold |= PN_PSO_INIT_CLIP_DIST;
    if (V.demote) fold |= PN_PSO_INIT_DEMOTE_KILL;
    PnVkbModuleDevice d = {
        .device = V.dev, .report_set = VKA_POOL_FB_SET, .report_binding = VKA_POOL_FB_BINDING, .report = vka_tex_pfb_flags(),
        .max_vertex_out_components = V.props.limits.maxVertexOutputComponents, .max_fragment_in_components = V.props.limits.maxFragmentInputComponents,
        .relay = SHADER_CFG_GET(pool_relay, 0), .fold = fold, .demote = V.demote != 0, .int64 = has_int64 != 0, .lower64 = SHADER_CFG_GET(i64_addr_lower, -1),
    };
    pn_vkb_modules_install(&d, (void **)&vk.vkCreateShaderModule, (void **)&vk.vkDestroyShaderModule);
    int views = SHADER_CFG_GET(img_decl, -1);
    PnVkbShaderHost sh = {
        .multi_viewport = V.multi_vp != 0, .mesh_compute = V.memu != 0, .declared_views = (views >= 0 ? views : vka_hal_defaults()->img_decl) != 0, .claims = SHADER_CFG_GET(gs_claim, true),
        .scaled = shader_scaled, .scale_counts = (const uint32_t *)vka_rs_sh, .constants = shader_constants,
    };
    pn_vkb_shaders_open(&sh);
}

// The shaders are made and kept in crates/rt-vk-backend/src/pipeline/shaders.rs, as are the shaders each program resolved to
#define SHADER_AT(f, g) (offsetof(PnVkbReplayShader, f) == offsetof(vka_shader, g))
_Static_assert(sizeof(PnVkbReplayShader) == sizeof(vka_shader) && sizeof(PnVkbConstants) == sizeof(vka_span) && offsetof(PnVkbConstants, bytes) == offsetof(vka_span, ptr) && SHADER_AT(c1, c1) && SHADER_AT(c1_size, c1_len) && SHADER_AT(refused, bad)
               && SHADER_AT(mesh, memu_d) && SHADER_AT(mesh_form, memu) && SHADER_AT(hash, chash) && SHADER_AT(fetches, rs_fb) && SHADER_AT(formats, idecl)
               && SHADER_AT(declared_views, idecl_views) && SHADER_AT(scales, rs_fetch) && SHADER_AT(atomics_stage, tbuf_stage), "a PnVkbReplayShader is a vka_shader");
#undef SHADER_AT
_Static_assert(sizeof(PnVkbProgramShaders) == sizeof(vka_progsh) && offsetof(PnVkbProgramShaders, bad) == offsetof(vka_progsh, bad), "a PnVkbProgramShaders is a vka_progsh");
_Static_assert(DMSH_VK_KIND_SUPPORT == 4 && DMSH_VK_SET_DRAW == 0 && VKA_GS_CLAIM_BINDING == 255, "pipeline/shaders.rs has these as numbers");
