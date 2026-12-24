// Shaders of the Vulkan replay: the entries of the libraries played (crates/rt-pso/src/played.rs) as VkShaderModules, and NVN programs resolved to one shader per stage.
// Modules are made at a program's first draw (the submit thread), not at nvnProgramSetShaders
#include "vka.h"
#include "vka_memu_spv.h"
#include "../nvn/nvn_gpu.h"
#include "../nvn/nvn_progsnap.h"   // BindProgram records' program copies
#include "../nvn/dmsh_chain.h"
#include "../nvn/dmsh_chain_vk.h"
#include "game_profile.h"
#include "../../include/pn_pso.h"
#include "../../include/pn_vk_backend.h"
#include "vka_hal.h"
#include "plat/plat.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define SHADER_CFG_GET(field, def) ({ const struct PnEngineConfig *c_ = vka_rt_cfg(); c_ ? c_->shader.field : (def); })
#else
#define SHADER_CFG_GET(field, def) (def)
#endif
enum {
    SHADER_STR_SHLIB_MODS,
    SHADER_STR_SHLIB,
    SHADER_STR_NVN_SHDUMP,
};
static inline const char *shader_str(int which) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    switch (which) {
    case SHADER_STR_SHLIB_MODS: return vka_rt_str(PnConfigStrId_ShlibMods);
    case SHADER_STR_SHLIB: return vka_rt_str(PnConfigStrId_Shlib);
    case SHADER_STR_NVN_SHDUMP: return vka_rt_str(PnConfigStrId_NvnShdump);
    default: return NULL;
    }
#else
    (void)which;
    return NULL;
#endif
}
static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;

// The words of every module come from crates/rt-pso/src/module: the library's, made ready for this device (how its subgroup operations run, what the driver needs worked around), and
// the variant asked for. The device, the switches and the profile are handed over once (module_open)
static void module_log(const char *line) { VLOG("%s", line); }
static void module_red(const char *line) { VRED("%s", line); }
static uint32_t module_pool(bool *reads) {   // made first where a prewarm's or preparing step's module is read before the first frame
    vka_tex_bindless_ready();
    *reads = vka_tex_pfb_flags() != 0;
    return vka_bindless_tex_slots();
}
static void module_table(void *record) { vka_tabpool_record(record); }
static void module_open(void) {
#ifdef DM_RUNTIME_PROFILE   // the generic host reads the profile's own lists instead of static const ones initialized from the macros
    const uint64_t *one_lane = g_profile.subgroup_one_lane, *centroid = g_profile.centroid_input;
#else
    static const uint64_t one_lane[] = DM_GAME_SUBGROUP_ONE_LANE;
    static const uint64_t centroid[] = DM_GAME_CENTROID_INPUT;
#endif
    PnModuleHost h = {
        .subgroup_size = V.subgroup_size, .subgroup_min = V.subgroup_min, .subgroup_max = V.subgroup_max,
        .subgroup_stages = V.subgroup_stages, .subgroup_req_stages = V.subgroup_req_stages, .subgroup_quad = V.subgroup_quad != 0,
        .shared_memory = V.props.limits.maxComputeSharedMemorySize, .geometry = V.geom != 0, .tessellation = V.tess != 0,
        .task = V.task != 0, .mesh = V.mesh != 0, .mesh_compute = V.memu != 0, .compute_invocations = V.props.limits.maxComputeWorkGroupInvocations,
        .task_invocations = V.task_inv, .mesh_invocations = V.mesh_inv,
        .texel_atomics = (vka_hal_quirks() & PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP) != 0,
        .defaults = vka_hal_defaults(),
        .one_lane = one_lane, .one_lane_count = DM_GAME_NSUBGROUP_ONE_LANE, .centroid = centroid, .centroid_count = DM_GAME_NCENTROID_INPUT,
        .decode = ZSTD_decompress, .pool = module_pool, .table_record = module_table, .flat_inputs = vka_memu_fs_flat, .capture = vka_tf_words,
        .log = module_log, .red = module_red,
    };
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    h.cfg = vka_rt_cfg();
#endif
    pn_module_open(&h);
}
static PnModuleShader words_of(const vka_shader *s) { return (PnModuleShader){s->lib, s->e, s->key, s->tbuf_ssbo_mask}; }
// A shader's module by a recipe, made at its first use (crates/rt-vk-backend/src/pipeline/modules.rs); VK_NULL_HANDLE: the module without it is the one, or it cannot be made (logged)
static VkShaderModule kept_module(const vka_shader *s, PnModuleRecipe r) {
    PnModuleShader sh = words_of(s);
    return (VkShaderModule)pn_vkb_module(&sh, s->modules, &r);
}
const char *vka_shader_lib_path(void) { return pn_played_path(); }
unsigned vka_shader_lib_differs(void) {
    const vka_shlib *L = pn_played_game();
    return L ? L->differs : 0;
}
// The game's library, opened with the mods' at the first call that needs one; NULL: nothing to play, for the whole run
static const vka_shlib *lib_load(void) {
    PnPlayedSource from = {
        .folder = dm_module_dir(), .file = shader_str(SHADER_STR_SHLIB), .mods = shader_str(SHADER_STR_SHLIB_MODS),
        .chain = DMSH_CHAIN, .vk_chain = DMSH_VK_CHAIN, .abi = DMSH_VK_ABI, .game = DM_GAME_ID, .compat = vka_abi_compat_of, .buffer_align = V.sb_align,
    };
    if (!pn_played_open(&from)) return NULL;
    static atomic_flag checked = ATOMIC_FLAG_INIT;
    const vka_shlib *L = pn_played_game();
    if (SHADER_CFG_GET(shlib_check, false) && !atomic_flag_test_and_set(&checked)) vka_shlib_check_all(L);
    return L;
}
static const dmsh_vk_entry *lib_find(uint64_t key, const vka_shlib **L) { return pn_played_find(key, (const void **)L); }   // the game's, or a mod's; *L kept when in none
uint64_t vka_shader_lib_id(void) { return lib_load() ? pn_played_id() : 0; }

// ---------- Static memory: buffers that live as long as the process ----------
typedef struct { VkBuffer buf; VkDeviceMemory mem; uint8_t *ptr; VkDeviceSize size, used; } stblk;
static stblk g_st;
int vka_static(VkDeviceSize n, VkDeviceSize align, vka_span *out) {
    if (!align) align = 16;
    pthread_mutex_lock(&g_mu);
    VkDeviceSize o = (g_st.used + align - 1) / align * align;
    if (!g_st.buf || o + n > g_st.size) {
        stblk b = {0}; b.size = n > (4u << 20) ? (n + 0xFFFF) & ~(VkDeviceSize)0xFFFF : 4u << 20;
        VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = b.size, .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT |
                                 VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_INDEX_BUFFER_BIT};
        VkMemoryRequirements mr; void *p = NULL; uint32_t t = UINT32_MAX;
        if (!vk.vkCreateBuffer(V.dev, &bi, NULL, &b.buf)) {
            vk.vkGetBufferMemoryRequirements(V.dev, b.buf, &mr);
            t = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
            VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = t};
            if (t == UINT32_MAX || vk.vkAllocateMemory(V.dev, &ai, NULL, &b.mem) || vk.vkBindBufferMemory(V.dev, b.buf, b.mem, 0) || vk.vkMapMemory(V.dev, b.mem, 0, VK_WHOLE_SIZE, 0, &p)) p = NULL;
        }
        if (!p) { pthread_mutex_unlock(&g_mu); VRED("static block of %llu bytes not allocated", (unsigned long long)b.size); return 0; }
        b.ptr = p; g_st = b; o = 0;   // the old block stays (its buffers are still bound by shaders)
    }
    g_st.used = o + n; *out = (vka_span){g_st.buf, g_st.ptr + o, o};
    pthread_mutex_unlock(&g_mu);
    return 1;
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

// ---------- Shaders by key ----------
// Made and kept in crates/rt-vk-backend/src/pipeline/shaders.rs, as are the shaders each program resolved to
#define SHADER_AT(f, g) (offsetof(PnVkbReplayShader, f) == offsetof(vka_shader, g))
_Static_assert(sizeof(PnVkbReplayShader) == sizeof(vka_shader) && sizeof(PnVkbConstants) == sizeof(vka_span) && offsetof(PnVkbConstants, bytes) == offsetof(vka_span, ptr) && SHADER_AT(c1, c1) && SHADER_AT(c1_size, c1_len) && SHADER_AT(refused, bad)
               && SHADER_AT(mesh, memu_d) && SHADER_AT(mesh_form, memu) && SHADER_AT(hash, chash) && SHADER_AT(fetches, rs_fb) && SHADER_AT(formats, idecl)
               && SHADER_AT(declared_views, idecl_views) && SHADER_AT(scales, rs_fetch) && SHADER_AT(atomics_stage, tbuf_stage), "a PnVkbReplayShader is a vka_shader");
#undef SHADER_AT
_Static_assert(sizeof(PnVkbProgramShaders) == sizeof(vka_progsh) && offsetof(PnVkbProgramShaders, bad) == offsetof(vka_progsh, bad), "a PnVkbProgramShaders is a vka_progsh");
_Static_assert(DMSH_VK_KIND_SUPPORT == 4 && DMSH_VK_SET_DRAW == 0 && VKA_GS_CLAIM_BINDING == 255, "pipeline/shaders.rs has these as numbers");
void vka_shader_free(vka_shader *s) {   // a derived one another thread made meanwhile: nothing uses it or its modules yet (NULL: nothing)
    if (!s) return;
    pn_vkb_modules_free(s->modules);
    free(s);
}
static const char *stage_name(int s) { static const char *n[] = {"vertex", "tess control", "tess evaluation", "geometry", "fragment", "compute", "task", "mesh"}; return s >= 0 && s < 8 ? n[s] : "?"; }
unsigned vka_shader_dyn_count(int proven) { return pn_played_handles(proven != 0); }
// A pixel shader drawn behind another mesh module than its own (vka_draw.c mesh_cut's depth draw): its inputs moved or made constant by map, a shader of its own. NULL: refused (logged)
vka_shader *vka_shader_remap(vka_shader *s, uint64_t map) { return (vka_shader *)pn_vkb_shader_remap((const PnVkbReplayShader *)s, map); }
VkShaderModule vka_shader_module(vka_shader *s, int variant) {
    return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_LIBRARY, .variant = variant});
}
int vka_shader_has_dual(vka_shader *s) {
    if (!s || s->e->stage != DMSH_VK_STAGE_FS) return 0;
    if (vka_shlib_module(s->lib, s->e, DMSH_VK_MOD_DUAL)) return 1;
    return vka_shader_module(s, DMSH_VK_MOD_DUAL) != VK_NULL_HANDLE;
}
// The base pixel module with the float outputs of umask / smask retyped for integer attachments; the base module itself where that is refused
VkShaderModule vka_shader_fout_module(vka_shader *s, uint32_t umask, uint32_t smask) {
    return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_OUTPUTS, .u = umask, .s = smask});
}
void vka_shader_imgfloat_counts(unsigned *made, unsigned *refused) { pn_vkb_modules_floated(made, refused); }
// A graphics stage's module with its float textures and images at the bindings of tex_u / tex_s (of its binding range) retyped as uint / int (vka_spv_img_retype), for
// integer texture views bound there (an R16G16_UINT, R32_UINT or RGBA8_UINT view: the hardware hands the shader their integer bits, and a float view of the same size,
// class_twin, converts them). Made on top of what the pipeline would use: the library variant, the vertex input or pixel output retype, the folded specialization constants.
// Made once per key; VK_NULL_HANDLE when it cannot be made (logged once per shader): the caller keeps the module without it
int vka_shader_tex_range(const vka_shader *s) {
    int st = s->e->stage;
    return st == DMSH_VK_STAGE_TS ? DMSH_VK_STAGE_TCS : st == DMSH_VK_STAGE_MS || st == DMSH_VK_STAGE_CS ? DMSH_VK_STAGE_VS : st;
}
VkShaderModule vka_shader_tex_module(vka_shader *s, const vka_texmod_key *k) {
    return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_TEXTURES, .variant = k->variant, .vin_u = k->vin_u, .vin_s = k->vin_s, .fout_u = k->fout_u, .fout_s = k->fout_s,
                                           .gl = k->frz, .u = k->tex_u, .s = k->tex_s});
}
int vka_shader_fout_retyped(vka_shader *s, uint32_t umask, uint32_t smask) {
    VkShaderModule m = vka_shader_fout_module(s, umask, smask);
    return m && m != vka_shader_module(s, DMSH_VK_MOD_BASE);
}
unsigned vka_shader_imgdecl_count(void) { return pn_vkb_shaders_declaring(); }   // PEANUTS: for the ctl stats line (vka_ctl.c)
vka_shader *vka_shader_make(const vka_shlib *L, uint64_t key) { return (vka_shader *)pn_vkb_shader_make(L, key); }

// A shader of the game's library by key, the library loaded if it is not yet (the prewarm threads, vka_pso.c); NULL = no library, not in it, or refused
vka_shader *vka_shader_by_key(uint64_t key) {
    const vka_shlib *L = lib_load();
    if (!L) return NULL;
    if (V.memu && !vka_shlib_find(L, key)) { vka_shader *d = vka_memu_by_key(key); if (d) return d; }   // a task / mesh shader's compute or vertex form (the prewarm list's)
    lib_find(key, &L);
    return vka_shader_make(L, key);
}
// the keys of the library's entries of one stage (DMSH_VK_STAGE_*), at most max of them in out, in key order: how many the library has (more than max: only
// max written), -1 = no library. For the compute warm-up (rt-vk-backend compute_warm.rs)
int vka_shader_lib_stage_keys(int stage, uint64_t *out, int max) {
    const vka_shlib *L = lib_load();
    return L ? pn_shlib_stage_keys((const uint8_t *)L->ent, L->h->entry_count, stage, out, max) : -1;
}
int vka_shader_lib_has(uint64_t key) { return lib_load() && pn_played_find(key, NULL); }
int vka_shader_memu_key(uint64_t key) {
    const vka_shlib *L = lib_load();
    if (!L || vka_shlib_find(L, key)) return 0;
    static const uint64_t tag[3] = {VKA_MEMU_KEY_CS, VKA_MEMU_KEY_CS ^ VKA_MEMU_KEY_GL, VKA_MEMU_KEY_VS};
    for (int i = 0; i < 3; i++) {
        const dmsh_vk_entry *e = vka_shlib_find(L, key ^ tag[i]);
        if (e && (e->stage == DMSH_VK_STAGE_TS || e->stage == DMSH_VK_STAGE_MS)) return 1;
    }
    return 0;
}
// Every shader of a library through the device's compiler: each module made, each stage's set-0 layout made, each compute shader's pipeline built (graphics pipelines need
// a pair and state, so vertex and pixel shaders stop at the module and layout). DM_VK_SHLIB_CHECK=1 runs it when the game's library loads; the selftest runs it on DM_VK_SHLIB.
// Returns the number of failures; one log line per failure kind and a summary
int vka_shlib_check_all(const vka_shlib *L) {
    unsigned n = L->h->entry_count, made = 0, refused = 0, nolayout = 0, cs = 0, csfail = 0; uint64_t t0 = now_ns();
    for (unsigned i = 0; i < n; i++) {
        const dmsh_vk_entry *e = &L->ent[i];
        vka_shader *s = vka_shader_make(L, e->key);
        if (!s) { refused++; continue; }
        made++;
        PnModuleShader sh1 = words_of(s);
        bool one_lane = false;
        pn_module_compute_variant(&sh1, &one_lane);
        for (int v = 1; v <= DMSH_VK_MOD_SHUFFLE_LDS; v++)   // the variants through the compiler too (counted as failures); not the shuffle module of a one-lane shader (cs_variant)
            if (vka_shlib_module(L, e, v) && !(v == DMSH_VK_MOD_SHUFFLE_LDS && e->stage == DMSH_VK_STAGE_CS && one_lane) && !vka_shader_module(s, v)) nolayout++;
        vka_shader *sh[VKA_NSTAGE] = {0}; int st = vka_nvn_stage(e->stage); if (st < 0) { nolayout++; continue; } sh[st] = s;
        vka_layout lay;
        if (!vka_layout_of(sh, st == 5, &lay)) { nolayout++; continue; }
        if (st == 5) { uint64_t t = now_ns(); cs++; if (!vka_cs_pipeline(s, &lay)) csfail++;
                       if (cs <= 3 || cs % 25 == 0) VLOG("shader library check: compute pipeline %u (%016llx) %.0f ms; %u / %u shaders", cs, (unsigned long long)e->key, (now_ns() - t) / 1e6, i + 1, n); }
        if ((i + 1) % 2000 == 0) VLOG("shader library check: %u / %u shaders, %.1f s", i + 1, n, (now_ns() - t0) / 1e9);
    }
    VLOG("shader library check: %u shaders, %u modules made, %u refused, %u without a layout, %u compute pipelines (%u failed), %.1f s",
         n, made, refused, nolayout, cs, csfail, (now_ns() - t0) / 1e9);
    vka_pso_save(1);
    return (int)(nolayout + csfail);
}

// ---------- Programs ----------
// By serial (a new serial at every nvnProgramSetShaders; gpb_prog_release drops it): the program's stage keys resolved to shaders, each at the NVN stage its entry names
void vka_prog_put(uint64_t serial, const vka_progsh *ps) { pn_vkb_program_put(serial, (const PnVkbProgramShaders *)ps); }
void gpb_prog_release(prog_t *p) { if (p && p->serial) pn_vkb_program_release(p->serial); }
// the program's shader parts are made in the background from now (rt-vk-backend pipeline/programs.rs), not at its first draw. On the game's thread only the stage keys
// are copied (made at nvnProgramSetShaders, prog_key); the shaders are resolved on the prefetch thread (vka_shaders_by_keys)
void gpb_prog_prefetch(const prog_t *p) {
    if (!p || !p->serial || !p->nstage) return;
    // Only a program whose stage keys were all made at nvnProgramSetShaders: prog_key would hash a missing one from the stage's code here, before the game has
    // placed or written it (and keep that key for the program's draws). Such a program is learned from its first draw's miss instead
    for (unsigned i = 0; i < p->nstage && i < 6; i++) if (!pn_nvn_prog_key_ready(p, i)) return;
    uint8_t md[6][8]; memset(md, 0, sizeof md); unsigned n = 0;
    for (unsigned i = 0; i < p->nstage && i < 6; i++) if (prog_key(p, i, md[n])) n++;
    vka_pso_prefetch(md, n);
}
// The shaders of stage keys, each at its NVN stage; 0 = no library, a key the library lacks or a refused shader (nothing logged: the program's first draw says it)
int vka_shaders_by_keys(const uint8_t md[6][8], unsigned n, vka_shader *sh[VKA_NSTAGE]) {
    if (!lib_load()) return 0;
    for (unsigned i = 0; i < n && i < 6; i++) {
        uint64_t key = pn_shlib_key(md[i]);
        const vka_shlib *L; const dmsh_vk_entry *en = lib_find(key, &L);
        if (!en) return 0;
        int st = vka_nvn_stage(en->stage);
        if (st < 0 || sh[st]) return 0;
        if (!(sh[st] = vka_shader_make(L, key))) return 0;   // L
    }
    return 1;
}
static int mem_read(uint64_t addr, void *out, size_t n) {
    if (vka_addr(addr, n, NULL, NULL, NULL)) { memcpy(out, (const void *)(uintptr_t)addr, n); return 1; }
    return !plat_mem_read(addr, out, n);
}

// PEANUTS begin: a program's shaders only when they were resolved before, loading, making and logging nothing (the render graph's comparison reads a
// submission's programs before the replay draws them). 0: not resolved yet (memory that holds no program is never)
int vka_prog_shaders_peek(const prog_t *p, vka_progsh *out) {
    memset(out, 0, sizeof *out);
    return p && p->serial && pn_vkb_program_find(p->serial, (PnVkbProgramShaders *)out);
}
// PEANUTS end
int vka_prog_shaders(const prog_t *p, vka_progsh *out) {
    memset(out, 0, sizeof *out);
    if (!p || !p->serial) return 0;
    if (pn_vkb_program_find(p->serial, (PnVkbProgramShaders *)out)) return 1;
    // memory that is no program (finalized, freed or reused by the game; BindProgram records hold copies, nvn_progsnap.h): its stages are not read, its draws are skipped
    if (!nvn_prog_is_program(p)) {
        out->bad |= VKA_BAD_MISSING; static _Atomic int n;
        if (atomic_fetch_add(&n, 1) < 4) VRED("a draw names program memory that holds no program (magic %08x, serial %llu): its draws are skipped", p->magic, (unsigned long long)p->serial);
        return 1;
    }
    if (!lib_load()) return 0;
    for (unsigned i = 0; i < p->nstage && i < 6; i++) {   // (a program has at most 6 shaders: nvn_program.c nvnProgramSetShaders)
        uint8_t md[8];
        if (!prog_key(p, i, md)) {   // a stage without shader data (no control section): the program cannot draw
            out->bad |= VKA_BAD_MISSING; static _Atomic int n;
            if (atomic_fetch_add(&n, 1) < 8) VRED("program serial %llu stage %u has no shader data (no control section): its draws are skipped", (unsigned long long)p->serial, i);
            continue;
        }
        uint64_t key = pn_shlib_key(md);
        const vka_shlib *L; const dmsh_vk_entry *en = lib_find(key, &L);
        if (!en) {
            out->bad |= VKA_BAD_MISSING;
            static _Atomic int n;
            if (atomic_fetch_add(&n, 1) < 32)
                VRED("shader %016llx (program stage %u) is not in the shader library", (unsigned long long)key, i);
            static const char *shd; static int shd_init;
            if (!shd_init) { shd = shader_str(SHADER_STR_NVN_SHDUMP); shd_init = 1; if (shd && *shd) mkdir(shd, 0777); }
            if (shd && p->sd[i].control) {
                char path[1024]; FILE *f; uint32_t ncode = 0, nctl = 0;
                pn_nvn_ctl_lens(p->sd[i].control, &nctl, &ncode);
                if (nctl == 0x48) nctl = 0xd8;
                snprintf(path, sizeof path, "%s/%016llx.ctl", shd, (unsigned long long)key);
                if ((f = fopen(path, "wb"))) { fwrite(p->sd[i].control, 1, nctl, f); fclose(f); }
                snprintf(path, sizeof path, "%s/%016llx.code", shd, (unsigned long long)key);
                if (p->sd[i].data && ncode && ncode < (1u << 24)) {
                    void *code = malloc(ncode);
                    if (code && mem_read(p->sd[i].data, code, ncode)) {
                        if ((f = fopen(path, "wb"))) { fwrite(code, 1, ncode, f); fclose(f); }
                    }
                    free(code);
                }
            }
            continue;
        }
        int st = vka_nvn_stage(en->stage);
        if (st < 0) { out->bad |= VKA_BAD_MISSING; continue; }   // (vka_shlib_open refuses a stage past DMSH_VK_STAGE_MS)
        if (out->sh[st]) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("program serial %llu has two %s shaders (%016llx, %016llx): the second is used", (unsigned long long)p->serial, stage_name(en->stage), (unsigned long long)out->sh[st]->key, (unsigned long long)key); }
        out->sh[st] = vka_shader_make(L, key);   // L
        if (!out->sh[st]) out->bad |= 1u << st;
    }
    vka_prog_put(p->serial, out);
    return 1;
}
// A task / mesh shader's base words for its compute form (vka_memu.c). malloc'd
uint32_t *vka_shader_memu_words(vka_shader *s, size_t *nb, char *err, size_t errn) {
    PnModuleShader sh = words_of(s);
    PnModuleMade o;
    uint32_t *w = pn_module_words(&sh, &(PnModuleRecipe){.kind = PN_MODULE_COMPUTE_FORM}, NULL, NULL, NULL, 0, &o);
    if (!w) {
        snprintf(err, errn, "%s", o.why);
        return NULL;
    }
    __atomic_store_n(&s->tbuf_ssbo_mask, o.atomics, __ATOMIC_RELEASE);
    *nb = o.bytes;
    return w;
}
