// Shaders of the Vulkan replay: the game's library (peanuts-docs/development/android/SHADERS.md), its entries as VkShaderModules, and NVN programs resolved to one shader per stage.
// The library is <pack folder>/shaders/v-<DMSH_VK_CHAIN>/dmsh_vk.lib beside its inputs.tsv (the pack folder is the one the modules came from, dm_module_dir), or the file
// DM_VK_SHLIB names. One whose chain, Vulkan chain or game is not this host's is refused with a [RED] line: the game runs on with no draws. While this version's library is
// not in the pack yet (the app's delta update makes it, peanuts-docs/development/android/SHADERS.md#delta-updates), another v-<V>/ of the pack whose header carries this host's DMSH_VK_ABI is played
// instead (the newest): what the replay reads of it is the same; the new library is taken from the next start. Modules are made at a program's first draw (the submit
// thread), not at nvnProgramSetShaders
#include "vka.h"
#include "vka_memu_spv.h"
#include "../nvn/nvn_gpu.h"
#include "../nvn/nvn_progsnap.h"   // BindProgram records' program copies
#include "../nvn/dmsh_chain.h"
#include "../nvn/dmsh_chain_vk.h"
#include "game_profile.h"
#include "../../include/pn_pso.h"
#include "vka_dynsrc.h"
#include "vka_hal.h"
#include "plat/plat.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <dirent.h>
#include <sys/stat.h>
#include <time.h>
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
static vka_shlib g_lib; static int g_lib_state;   // 0 not tried, 1 loaded, -1 none
static char g_lib_path[1024];                       // the library loaded (vka_shader_lib_path)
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
        .shared_memory = V.props.limits.maxComputeSharedMemorySize, .mesh = V.mesh != 0, .mesh_compute = V.memu != 0,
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
static VkShaderModule words_module(uint32_t *w, PnModuleMade *o) {   // w is taken; VK_NULL_HANDLE: o->why
    if (!w) return VK_NULL_HANDLE;
    VkShaderModuleCreateInfo ci = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = o->bytes, .pCode = w};
    VkShaderModule mod = VK_NULL_HANDLE;
    VkResult r = vk.vkCreateShaderModule(V.dev, &ci, NULL, &mod);
    free(w);
    if (!r) return mod;
    snprintf(o->why, sizeof o->why, "vkCreateShaderModule %d", r);
    return VK_NULL_HANDLE;
}
static VkShaderModule recipe_module(const vka_shader *s, PnModuleRecipe r, PnModuleMade *o) {
    PnModuleShader sh = words_of(s);
    return words_module(pn_module_words(&sh, &r, NULL, NULL, NULL, 0, o), o);
}
uint32_t vka_shader_sg_pin(int stage) { return pn_module_subgroup_pin(stage); }
int vka_shader_centroid_loc(uint64_t key) { return pn_module_centroid(key); }
VkShaderModule vka_shader_cs_module(vka_shader *s) {
    PnModuleShader sh = words_of(s);
    int v = pn_module_compute_variant(&sh, NULL);
    VkShaderModule m = v != DMSH_VK_MOD_BASE ? vka_shader_module(s, v) : VK_NULL_HANDLE;
    return m ? m : vka_shader_module(s, DMSH_VK_MOD_BASE);   // (that module not made: logged by vka_shader_module; the base one) through vka_shader_module (vka_shader_drop_modules)
}
const char *vka_shader_lib_path(void) { return g_lib_path; }
unsigned vka_shader_lib_differs(void) { return g_lib_state > 0 ? g_lib.differs : 0; }
// the shaders files mods bring (peanuts-docs/development/android/SHADERS.md "Shaders a mod brings"). DM_VK_SHLIB_MODS names libraries of the shaders a mod's files hold that the
// game's library lacks (engine/peanuts/mods/mod_shaders.py; the launcher passes those of the mods a start takes files from, first mod first, separated by ':'). They are
// opened when the game's library is, checked as it is (versions or ABI, game), and taken only when the replay reads them as it reads the game's (the same translator
// answers and ABI differences); a key the game's library lacks is looked up in them in their order (lib_find)
#define VKA_MOD_LIBS 8
static vka_shlib g_mlib[VKA_MOD_LIBS]; static unsigned g_nmlib;
static void mod_libs_load(void) {
    const char *env = shader_str(SHADER_STR_SHLIB_MODS); char *list = env && *env ? strdup(env) : NULL, *save = NULL;
    for (char *p = list ? strtok_r(list, ":", &save) : NULL; p; p = strtok_r(NULL, ":", &save)) {
        char err[256] = ""; vka_shlib *L = &g_mlib[g_nmlib];
        if (g_nmlib == VKA_MOD_LIBS) { VRED("mod shader library %s left out: only %d are read", p, VKA_MOD_LIBS); continue; }
        if (!vka_shlib_open(L, p, DMSH_CHAIN, DMSH_VK_CHAIN, DM_GAME_ID, DMSH_VK_ABI, err, sizeof err)) { VRED("mod shader library %s refused: %s; the mod's own shaders are not drawn", p, err); continue; }
        if (L->differs != g_lib.differs || L->h->subgroup_size != g_lib.h->subgroup_size || L->h->ssbo_align != g_lib.h->ssbo_align) {
            VRED("mod shader library %s refused: made for other translator answers or another ABI than the game's library (subgroups %u / %u, storage buffers %u / %u); the mod's own "
                 "shaders are not drawn", p, L->h->subgroup_size, g_lib.h->subgroup_size, L->h->ssbo_align, g_lib.h->ssbo_align);
            vka_shlib_close(L); continue;
        }
        VLOG("mod shader library %s: %u shaders, %.1f MB, searched after the game's", p, L->h->entry_count, L->size / 1e6); g_nmlib++;
    }
    free(list);
}
static const dmsh_vk_entry *lib_find(uint64_t key, const vka_shlib **L) {
    const dmsh_vk_entry *e = vka_shlib_find(&g_lib, key); *L = &g_lib;
    for (unsigned i = 0; !e && i < g_nmlib; i++) if ((e = vka_shlib_find(&g_mlib[i], key))) *L = &g_mlib[i];
    return e;
}
static int lib_load(void) {
    if (g_lib_state) return g_lib_state > 0;
    g_lib_state = -1;
    char path[1024], err[256]; const char *e = shader_str(SHADER_STR_SHLIB); const char *dir = dm_module_dir(); dir = dir && *dir ? dir : ".";
    if (e && *e) snprintf(path, sizeof path, "%s", e);
    else snprintf(path, sizeof path, "%s/shaders/" DMSH_VK_DIR_PREFIX "%s/" DMSH_VK_LIB_FILE, dir, DMSH_VK_CHAIN);
    int have = !access(path, R_OK) && vka_shlib_open(&g_lib, path, DMSH_CHAIN, DMSH_VK_CHAIN, DM_GAME_ID, DMSH_VK_ABI, err, sizeof err);
    if (!have && !(e && *e)) {   // this version's library not in the pack (yet): the newest other v-<V>/ that this host reads the same (its ABI), else the newest of a compatible older ABI
        char why[256]; snprintf(why, sizeof why, "%s", access(path, R_OK) ? "missing" : err);
        char sd[1024], best[1024] = ""; time_t bt = 0; int mode = 4;
        snprintf(sd, sizeof sd, "%s/shaders", dir);
        DIR *d = opendir(sd); struct dirent *de;
        while (d && (de = readdir(d))) {
            if (strncmp(de->d_name, DMSH_VK_DIR_PREFIX, strlen(DMSH_VK_DIR_PREFIX))) continue;
            char p[1024]; struct stat st; char e2[256];
            if (snprintf(p, sizeof p, "%s/%s/" DMSH_VK_LIB_FILE, sd, de->d_name) >= (int)sizeof p || stat(p, &st) || !strcmp(p, path)) continue;
            int candidate = vka_shlib_candidate(p, DMSH_CHAIN, DMSH_VK_CHAIN, DM_GAME_ID, e2, sizeof e2);
            if (candidate < 0) {
                VLOG("shader library %s not usable here: %s", p, e2);
                continue;
            }
            if (pn_shlib_prefer(candidate, st.st_mtime, mode, bt)) {
                snprintf(best, sizeof best, "%s", p);
                mode = candidate;
                bt = st.st_mtime;
            }
        }
        if (d) closedir(d);
        if (mode < 3 && vka_shlib_open(&g_lib, best, DMSH_CHAIN, DMSH_VK_CHAIN, DM_GAME_ID, DMSH_VK_ABI, err, sizeof err)) {
            char v[17], a[13]; vka_shlib_str(g_lib.h->vk_chain, v); memcpy(a, g_lib.h->abi, 12); a[12] = 0;
            if (g_lib.by_abi == 2) VLOG("shader library %s: this host's version %s is %s (the app's shader update makes it); playing version %s, of the older ABI %s that this host's %s "
                                        "still plays (vka_abi_compat.h: differences %#x)", path, DMSH_VK_CHAIN, why, v, a, DMSH_VK_ABI, g_lib.differs);
            else VLOG("shader library %s: this host's version %s is %s (the app's shader update makes it); playing version %s, the same ABI %s", path, DMSH_VK_CHAIN, why, v, DMSH_VK_ABI);
            snprintf(path, sizeof path, "%s", best); have = 1;
        } else if (mode == 3 && vka_shlib_open(&g_lib, best, NULL, NULL, DM_GAME_ID, NULL, err, sizeof err)) {
            char v[17]; vka_shlib_str(g_lib.h->vk_chain, v);
            VRED("shader library %s: this host's version %s is %s; playing version %s, made before versioned shader updates (no ABI in its header, this host's is %s): "
                 "it may draw wrong. Update the shaders once in the app; later updates are then partial", path, DMSH_VK_CHAIN, why, v, DMSH_VK_ABI);
            snprintf(path, sizeof path, "%s", best); have = 1;
        } else { VRED("no shader library at %s (the pack's shaders/" DMSH_VK_DIR_PREFIX "%s: %s) and none of another version with this host's ABI %s: nothing is drawn", path, DMSH_VK_CHAIN, why, DMSH_VK_ABI); return 0; }
    }
    if (!have) { VRED("shader library %s refused: %s; nothing is drawn", path, access(path, R_OK) ? "missing" : err); return 0; }
    snprintf(g_lib_path, sizeof g_lib_path, "%s", path);
    // The translator's answers in the header against this device: modules built for 64-lane subgroups split ballots and shuffles into 32-lane halves, so they are right on
    // 32 or 64 lanes; storage buffers are bound rounded down to ssbo_align, which the device's alignment must divide (peanuts-docs/development/android/SHADERS.md "Translator answers")
    unsigned sg = g_lib.h->subgroup_size ? g_lib.h->subgroup_size : 32, sa = g_lib.h->ssbo_align;
    pn_module_library(sg);
    if (sa && (sa % V.sb_align)) { VRED("shader library %s refused: built for storage buffers at %u-byte boundaries, the device needs %llu; nothing is drawn", path, sa, (unsigned long long)V.sb_align); vka_shlib_close(&g_lib); return 0; }
    char inputs[17]; vka_shlib_str(g_lib.h->inputs, inputs);
    VLOG("shader library %s: %u shaders, %u modules, %.1f MB (chain %s, Vulkan chain %s, inputs %s; %u-lane subgroups, storage buffers at %u)", path, g_lib.h->entry_count, g_lib.h->mod_count,
         g_lib.size / 1e6, DMSH_CHAIN, DMSH_VK_CHAIN, inputs, sg, sa ? sa : 1);
    g_lib_state = 1;
    mod_libs_load();   // PEANUTS: the mods' own shaders (above)
    if (SHADER_CFG_GET(shlib_check, false)) vka_shlib_check_all(&g_lib);
    return 1;
}
// The library played as one number: FNV-1a of its header (chains, game, profile inputs, table sizes, blob size, ABI), which every rebuild or shader update changes. 0 = none
uint64_t vka_shader_lib_id(void) {
    if (!lib_load()) return 0;
    const uint8_t *p = (const uint8_t *)g_lib.h; uint64_t h = 1469598103934665603ull;
    for (size_t i = 0; i < sizeof *g_lib.h; i++) h = (h ^ p[i]) * 1099511628211ull;
    return h ? h : 1;
}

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
// ---------- Texture pool reads: every module made reports the pool IDs it reads (pn_pso_pool_fb_alloc; vka_tex.c "Texture pool reads") ----------
// The hook sits over vkCreateShaderModule, so every module of the library and every variant made from it at pipeline time (vertex inputs, outputs, textures retyped,
// geometry claim and link, folded constants) carries the code; the replay's own modules read no pool and pass unchanged. A pixel module given
// EarlyFragmentTests (its stores would otherwise move its depth test after shading) gets a twin without them for the pipelines whose tests must stay late: alpha to
// coverage, or the alpha test on when its discard is the module's only one (vka_shader_pfb_pick, vka_pso.c). A module the rewrite refuses is used as it is: its pool
// reads report nothing (counted, logged)
static PFN_vkCreateShaderModule g_csm_next; static PFN_vkDestroyShaderModule g_dsm_next;
static int g_has_demote;
static _Atomic uint64_t g_pfb_mods, g_pfb_sites, g_pfb_early, g_pfb_blind;
static VkResult VKAPI_CALL demote_csm_next(VkDevice d, const VkShaderModuleCreateInfo *ci, const VkAllocationCallbacks *a, VkShaderModule *m) {
    if (!g_has_demote || !ci || !ci->pCode || ci->codeSize < 20)
        return g_csm_next(d, ci, a, m);
    size_t dn = 0;
    uint32_t *dw = pn_pso_demote_kill_alloc(ci->pCode, ci->codeSize / 4, true, &dn);
    if (!dw)
        return g_csm_next(d, ci, a, m);
    VkShaderModuleCreateInfo c3 = *ci;
    c3.codeSize = dn * 4;
    c3.pCode = dw;
    VkResult r = g_csm_next(d, &c3, a, m);
    free(dw);
    return r;
}
static VkResult VKAPI_CALL csm_pfb(VkDevice d, const VkShaderModuleCreateInfo *ci, const VkAllocationCallbacks *a, VkShaderModule *m) {
    unsigned fl = vka_tex_pfb_flags();
    if (!fl || !ci || !ci->pCode || ci->codeSize < 20) return pn_pso_relay_note(pn_pso_pos_csm((PnPsoCsmFn)demote_csm_next, d, ci, a, m), ci, m, "");
    size_t on = 0; int sites = 0, kind = 0; char err[200] = "";
    uint32_t *o = pn_pso_pool_fb_alloc(ci->pCode, ci->codeSize / 4, DMSH_VK_SET_POOL, DMSH_VK_POOL_TEX_BINDING, VKA_POOL_FB_SET, VKA_POOL_FB_BINDING, fl, DMSH_VK_SPEC_ALPHA_FUNC, &on, &sites, &kind, err, sizeof err);
    if (!o) {
        if (err[0]) { uint64_t n = atomic_fetch_add(&g_pfb_blind, 1); if (n < 8) VRED("texture pool reads: a module's pool reads report nothing (%s): a texture it alone reads through the pool is not made", err); }
        return pn_pso_relay_note(demote_csm_next(d, ci, a, m), ci, m, err);
    }
    VkShaderModuleCreateInfo c2 = *ci; c2.codeSize = on * 4; c2.pCode = o;
    VkResult r = pn_pso_relay_note(demote_csm_next(d, &c2, a, m), ci, m, err);
    free(o);
    if (r) return r;
    uint64_t nm = atomic_fetch_add(&g_pfb_mods, 1) + 1; atomic_fetch_add(&g_pfb_sites, (uint64_t)sites);
    if (kind) {   // the twin without EarlyFragmentTests
        atomic_fetch_add(&g_pfb_early, 1);
        size_t ln = 0; int ls = 0, lk = 0; uint32_t *l = pn_pso_pool_fb_alloc(ci->pCode, ci->codeSize / 4, DMSH_VK_SET_POOL, DMSH_VK_POOL_TEX_BINDING, VKA_POOL_FB_SET, VKA_POOL_FB_BINDING, fl & ~(unsigned)PN_PSO_PFB_EARLY,
                                                            DMSH_VK_SPEC_ALPHA_FUNC, &ln, &ls, &lk, err, sizeof err);
        VkShaderModule lm = VK_NULL_HANDLE;
        if (l) { c2.codeSize = ln * 4; c2.pCode = l; if (demote_csm_next(d, &c2, a, &lm)) lm = VK_NULL_HANDLE; free(l); }
        if (lm) pn_pso_twin_add((uint64_t)*m, (uint64_t)lm, kind);
        if (!l) {   // no twin: the module without the mode serves every pipeline (late tests: correct, slower)
            pn_pso_relay_forget((uint64_t)*m);
            g_dsm_next(d, *m, a); *m = VK_NULL_HANDLE;
            uint32_t *w2 = pn_pso_pool_fb_alloc(ci->pCode, ci->codeSize / 4, DMSH_VK_SET_POOL, DMSH_VK_POOL_TEX_BINDING, VKA_POOL_FB_SET, VKA_POOL_FB_BINDING, fl & ~(unsigned)PN_PSO_PFB_EARLY, DMSH_VK_SPEC_ALPHA_FUNC, &ln, &ls, &lk, err, sizeof err);
            if (!w2) return pn_pso_relay_note(demote_csm_next(d, ci, a, m), ci, m, "");
            c2.codeSize = ln * 4; c2.pCode = w2; r = pn_pso_relay_note(demote_csm_next(d, &c2, a, m), ci, m, ""); free(w2);
        }
    }
    if (nm == 1 || !(nm & (nm - 1)))
        VLOG("texture pool reads: %llu modules report the pool IDs they read (%llu reads given the code, %llu pixel modules with early depth tests and a twin without, %llu refused; DM_VK_POOL_FB=0 off)",
             (unsigned long long)nm, (unsigned long long)atomic_load(&g_pfb_sites), (unsigned long long)atomic_load(&g_pfb_early), (unsigned long long)atomic_load(&g_pfb_blind));
    return r;
}
static void VKAPI_CALL dsm_pfb(VkDevice d, VkShaderModule m, const VkAllocationCallbacks *a) {
    VkShaderModule late = (VkShaderModule)pn_pso_twin_take((uint64_t)m);
    pn_pso_relay_forget((uint64_t)m);
    if (late) g_dsm_next(d, late, a);
    g_dsm_next(d, m, a);
}
static int32_t relay_make(const uint32_t *w, size_t nw, uint64_t *m) {
    VkShaderModuleCreateInfo c = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = nw * 4, .pCode = w};
    return g_csm_next(V.dev, &c, NULL, (VkShaderModule *)m);
}
static void relay_drop(uint64_t m) {
    g_dsm_next(V.dev, (VkShaderModule)m, NULL);
}
void vka_shader_pfb_hook(void) {
    if (!vk.vkCreateShaderModule || vk.vkCreateShaderModule == csm_pfb || !vk.vkDestroyShaderModule) return;
    g_csm_next = vk.vkCreateShaderModule; vk.vkCreateShaderModule = csm_pfb;
    g_dsm_next = vk.vkDestroyShaderModule; vk.vkDestroyShaderModule = dsm_pfb;
}
void vka_shader_relay_init(void) {
    module_open();
    g_has_demote = V.demote;
    int flags = SHADER_CFG_GET(fold, 1);
    if (!V.clip_dist)
        flags |= PN_PSO_INIT_CLIP_DIST;
    if (g_has_demote)
        flags |= PN_PSO_INIT_DEMOTE_KILL;
    pn_pso_relay_init(SHADER_CFG_GET(pool_relay, 0), vka_tex_pfb_flags(), V.props.limits.maxVertexOutputComponents, V.props.limits.maxFragmentInputComponents, relay_make, relay_drop, flags);
}
// PEANUTS begin: modules whose 64-bit integers only carry buffer addresses made without them on a device without shaderInt64 (rt-pso pn_pso_lower_addr64;
// peanuts-docs/reference/shaders.md "Shaders with 64-bit integers on a driver without shaderInt64"). Under the pool-reads hook, so it sees the module that hook
// makes; a module the rewrite refuses goes to the driver as it is (logged for the first few)
static PFN_vkCreateShaderModule g_addr64_chain; static _Atomic uint64_t g_addr64_made, g_addr64_kept; static const char *g_addr64_reason = "";
static VkResult VKAPI_CALL csm_addr64(VkDevice d, const VkShaderModuleCreateInfo *ci, const VkAllocationCallbacks *a, VkShaderModule *m) {
    if (!ci || !ci->pCode || ci->codeSize < 20) return g_addr64_chain(d, ci, a, m);
    PnAddr64 lr;
    uint32_t *o = pn_pso_lower_addr64(&lr, ci->pCode, ci->codeSize / 4);
    if (!o) {
        if (lr.why[0] && atomic_fetch_add(&g_addr64_kept, 1) < 4) VRED("64-bit integers: a module kept them (%s); rewrite on because %s, so the driver may refuse it", lr.why, g_addr64_reason);
        return g_addr64_chain(d, ci, a, m);
    }
    VkShaderModuleCreateInfo c2 = *ci; c2.codeSize = lr.nwords * 4; c2.pCode = o;
    VkResult r = g_addr64_chain(d, &c2, a, m);
    free(o);
    if (r) return r;   // counted only when the driver took it
    uint64_t n = atomic_fetch_add(&g_addr64_made, 1) + 1;
    if (n == 1 || !(n & (n - 1))) VLOG("64-bit integers: %llu modules made without them (their addresses bit-cast from two 32-bit words; %llu kept them; DM_VK_I64_ADDR_LOWER=0 off)",
                                       (unsigned long long)n, (unsigned long long)atomic_load(&g_addr64_kept));
    return r;
}
void vka_shader_addr64_hook(int has_int64) {
    // DM_VK_I64_ADDR_LOWER (restart): 1 rewrites with any device (a test on one that has shaderInt64), 0 never; unset: only without shaderInt64
    int sw = SHADER_CFG_GET(i64_addr_lower, -1), on = pn_pso_addr64_wanted(sw, has_int64);
    g_addr64_reason = sw >= 0 ? "DM_VK_I64_ADDR_LOWER=1" : "the device lacks shaderInt64";
    VLOG("64-bit integers in shaders: the device %s shaderInt64; address-only ones %s", has_int64 ? "has" : "lacks", on ? "rewritten to 32-bit words" : "kept");
    if (!on || !vk.vkCreateShaderModule || vk.vkCreateShaderModule == csm_addr64) return;
    g_addr64_chain = vk.vkCreateShaderModule; vk.vkCreateShaderModule = csm_addr64;
}
// PEANUTS end

// ---------- Shaders by key ----------
typedef struct { uint64_t key; vka_shader *sh; const vka_shlib *lib; } shent;
static shent *g_sh; static size_t g_shcap, g_shn;
typedef struct {
    VkShaderModule mods[VKA_MOD_CENTROID_INPUT + 1];
    struct vka_vinmod *vin, *fout;
    struct vka_imgmod *img;
    struct vka_texmod *tex;
    struct vka_gslink *gslink;
    VkShaderModule gs_claim;
    VkShaderModule frz[2];
} sh_detached;
typedef struct { vka_shader *sh; uint32_t pins; } sh_pin_ent;
#define SH_PIN_TOMB ((vka_shader *)(uintptr_t)1)
static pthread_mutex_t g_pin_mu = PTHREAD_MUTEX_INITIALIZER;
static sh_pin_ent *g_pins;
static size_t g_pin_cap, g_pin_used, g_pin_live;
static _Atomic int g_pp_drop_ok;
static _Atomic int g_pp_pin_oom;
static size_t sh_pin_slot(const vka_shader *s, size_t cap) {
    return (size_t)(((uintptr_t)s * 0x9E3779B97F4A7C15ull) >> 17) & (cap - 1);
}
static void sh_pin_grow(void) {
    size_t nc = g_pin_cap ? (g_pin_live * 4 > g_pin_cap ? g_pin_cap * 2 : g_pin_cap) : 64;
    sh_pin_ent *n = calloc(nc, sizeof *n);
    if (!n) {
        atomic_store_explicit(&g_pp_pin_oom, 1, memory_order_release);
        atomic_store_explicit(&g_pp_drop_ok, 0, memory_order_release);
        return;
    }
    for (size_t i = 0; i < g_pin_cap; i++) {
        vka_shader *s = g_pins[i].sh;
        if (!s || s == SH_PIN_TOMB || !g_pins[i].pins) continue;
        size_t j = sh_pin_slot(s, nc);
        while (n[j].sh) j = (j + 1) & (nc - 1);
        n[j] = g_pins[i];
    }
    free(g_pins);
    g_pins = n;
    g_pin_cap = nc;
    g_pin_used = g_pin_live;
}
static uint32_t sh_pin_count_locked(const vka_shader *s) {
    if (!g_pin_cap || !s) return 0;
    size_t i = sh_pin_slot(s, g_pin_cap);
    for (size_t step = 0; step < g_pin_cap; step++, i = (i + 1) & (g_pin_cap - 1)) {
        vka_shader *cur = g_pins[i].sh;
        if (!cur) return 0;
        if (cur == s) return g_pins[i].pins;
    }
    return 0;
}
static int sh_detach_locked(vka_shader *s, sh_detached *out) {
    memset(out, 0, sizeof *out);
    int any = 0;
    for (size_t v = 0; v < sizeof s->mods / sizeof *s->mods; v++) {
        VkShaderModule m = __atomic_load_n(&s->mods[v], __ATOMIC_RELAXED);
        if (m) {
            out->mods[v] = m;
            __atomic_store_n(&s->mods[v], VK_NULL_HANDLE, __ATOMIC_RELEASE);
            any = 1;
        }
    }
    if (s->vin) { out->vin = s->vin; s->vin = NULL; any = 1; }
    if (s->fout) { out->fout = s->fout; s->fout = NULL; any = 1; }
    if (s->img) { out->img = s->img; s->img = NULL; any = 1; }
    if (s->tex) { out->tex = s->tex; s->tex = NULL; any = 1; }
    if (s->gslink) { out->gslink = s->gslink; s->gslink = NULL; any = 1; }
    VkShaderModule gc = __atomic_load_n(&s->gs_claim, __ATOMIC_RELAXED);
    if (gc) {
        out->gs_claim = gc;
        __atomic_store_n(&s->gs_claim, VK_NULL_HANDLE, __ATOMIC_RELEASE);
        any = 1;
    }
    for (size_t i = 0; i < 2; i++) {
        if (s->frz[i]) { out->frz[i] = s->frz[i]; s->frz[i] = VK_NULL_HANDLE; any = 1; }
    }
    return any;
}
static int sh_mod_push(VkShaderModule *stk, VkShaderModule **heap, size_t *n, size_t *cap, VkShaderModule m) {
    if (!m) return 1;
    VkShaderModule *arr = *heap ? *heap : stk;
    for (size_t i = 0; i < *n; i++) if (arr[i] == m) return 1;
    if (*n == *cap) {
        size_t nc = *cap * 2;
        VkShaderModule *p = *heap ? realloc(*heap, nc * sizeof *p) : malloc(nc * sizeof *p);
        if (!p) return 0;
        if (!*heap) memcpy(p, stk, *n * sizeof *p);
        *heap = p;
        *cap = nc;
        arr = p;
    }
    arr[(*n)++] = m;
    return 1;
}
static void sh_destroy_mod(VkShaderModule m) {
    if (!m) return;
    if (g_dsm_next) dsm_pfb(V.dev, m, NULL);
    else vk.vkDestroyShaderModule(V.dev, m, NULL);
}
static size_t sh_destroy_detached(sh_detached *d);
void vka_shader_pp_allow_drop(int allow) {
    if (allow && atomic_load_explicit(&g_pp_pin_oom, memory_order_acquire)) allow = 0;
    atomic_store_explicit(&g_pp_drop_ok, allow != 0, memory_order_release);
}
void vka_shader_lib_advise_drop(void) {
    pthread_mutex_lock(&g_mu);
    if (g_lib_state > 0) vka_shlib_advise_drop(&g_lib);
    for (unsigned i = 0; i < g_nmlib; i++) vka_shlib_advise_drop(&g_mlib[i]);
    pthread_mutex_unlock(&g_mu);
}
void vka_shader_pp_pin(vka_shader *s) {
    if (!s) return;
    pthread_mutex_lock(&g_pin_mu);
    if (2 * (g_pin_used + 1) > g_pin_cap) sh_pin_grow();
    int placed = 0;
    if (g_pin_cap) {
        size_t first_tomb = SIZE_MAX;
        size_t i = sh_pin_slot(s, g_pin_cap);
        for (size_t step = 0; step < g_pin_cap; step++, i = (i + 1) & (g_pin_cap - 1)) {
            vka_shader *cur = g_pins[i].sh;
            if (!cur) {
                size_t at = first_tomb != SIZE_MAX ? first_tomb : i;
                if (at == i) g_pin_used++;
                g_pins[at] = (sh_pin_ent){s, 1};
                g_pin_live++;
                placed = 1;
                break;
            }
            if (cur == SH_PIN_TOMB) {
                if (first_tomb == SIZE_MAX) first_tomb = i;
                continue;
            }
            if (cur == s) {
                g_pins[i].pins++;
                placed = 1;
                break;
            }
        }
        if (!placed && first_tomb != SIZE_MAX) {
            g_pins[first_tomb] = (sh_pin_ent){s, 1};
            g_pin_live++;
            placed = 1;
        }
    }
    if (!placed) {
        atomic_store_explicit(&g_pp_pin_oom, 1, memory_order_release);
        atomic_store_explicit(&g_pp_drop_ok, 0, memory_order_release);
    }
    pthread_mutex_unlock(&g_pin_mu);
}
void vka_shader_pp_unpin(vka_shader *s) {
    if (!s) return;
    sh_detached det;
    int do_free = 0;
    pthread_mutex_lock(&g_pin_mu);
    if (g_pin_cap) {
        size_t i = sh_pin_slot(s, g_pin_cap);
        for (size_t step = 0; step < g_pin_cap; step++, i = (i + 1) & (g_pin_cap - 1)) {
            vka_shader *cur = g_pins[i].sh;
            if (!cur) break;
            if (cur != s) continue;
            if (g_pins[i].pins > 1) {
                g_pins[i].pins--;
            } else {
                g_pins[i].sh = SH_PIN_TOMB;
                g_pins[i].pins = 0;
                if (g_pin_live) g_pin_live--;
                if (!g_pin_live) {
                    memset(g_pins, 0, g_pin_cap * sizeof *g_pins);
                    g_pin_used = 0;
                }
                if (atomic_load_explicit(&g_pp_drop_ok, memory_order_acquire) &&
                    !atomic_load_explicit(&g_pp_pin_oom, memory_order_acquire)) {
                    pthread_mutex_lock(&g_mu);
                    do_free = sh_detach_locked(s, &det);
                    pthread_mutex_unlock(&g_mu);
                }
            }
            break;
        }
    }
    pthread_mutex_unlock(&g_pin_mu);
    if (do_free) sh_destroy_detached(&det);
}

// the library modules of every shader destroyed (vka_shader_module makes one again at its next use). For the end of the preparing step (vka_pso.c
// pp_prepare), which makes the modules of every program of the game to compile them into the driver's cache: tens of thousands, 1.2 GiB in Super Mario Odyssey,
// of which a session draws with a few hundred. Only while no other thread makes pipelines, and no kept pipeline library is keyed by a module. A shader with
// derived modules (retyped inputs or textures, a geometry claim, folded constants) is left as it is. Returns the modules destroyed
size_t vka_shader_drop_modules(void) {
    if (atomic_load_explicit(&g_pp_pin_oom, memory_order_acquire)) return 0;
    sh_detached *list = NULL;
    size_t count = 0, cap = 0;
    pthread_mutex_lock(&g_pin_mu);
    pthread_mutex_lock(&g_mu);
    for (size_t i = 0; i < g_shcap; i++) {
        vka_shader *s = g_sh[i].sh;
        if (!s || sh_pin_count_locked(s)) continue;
        if (count == cap) {
            size_t nc = cap ? cap * 2 : 64;
            sh_detached *p = realloc(list, nc * sizeof *p);
            if (!p) break;
            list = p;
            cap = nc;
        }
        if (sh_detach_locked(s, &list[count])) count++;
    }
    pthread_mutex_unlock(&g_mu);
    pthread_mutex_unlock(&g_pin_mu);
    size_t n = 0;
    for (size_t i = 0; i < count; i++) n += sh_destroy_detached(&list[i]);
    free(list);
    return n;
}
static size_t hslot(uint64_t k, size_t cap) { return (size_t)((k * 0x9E3779B97F4A7C15ull) >> 17) & (cap - 1); }
static shent *sh_find(uint64_t key, const vka_shlib *L) {
    if (!g_shcap) return NULL;
    for (size_t i = hslot(key, g_shcap);; i = (i + 1) & (g_shcap - 1)) { if (!g_sh[i].sh) return NULL; if (g_sh[i].key == key && g_sh[i].lib == L) return &g_sh[i]; }
}
static void sh_put(uint64_t key, const vka_shlib *L, vka_shader *s) {
    if (2 * (g_shn + 1) > g_shcap) {
        size_t nc = g_shcap ? 2 * g_shcap : 1024; shent *n = calloc(nc, sizeof *n);
        for (size_t i = 0; i < g_shcap; i++) if (g_sh[i].sh) { size_t j = hslot(g_sh[i].key, nc); while (n[j].sh) j = (j + 1) & (nc - 1); n[j] = g_sh[i]; }
        free(g_sh); g_sh = n; g_shcap = nc;
    }
    size_t j = hslot(key, g_shcap); while (g_sh[j].sh) j = (j + 1) & (g_shcap - 1);
    g_sh[j] = (shent){key, s, L}; g_shn++;
}
static const char *stage_name(int s) { static const char *n[] = {"vertex", "tess control", "tess evaluation", "geometry", "fragment", "compute", "task", "mesh"}; return s >= 0 && s < 8 ? n[s] : "?"; }
// The fallback arrays of dynamic texture handles (DMSH_VK_KIND_TEX_DYN / SAMP_DYN) run only when their handles come from c2's tables, where the replay puts slot
// indices (vka_bind.c), decided per shader from its module (vka_dynsrc.h vkds_prove): a handle from the game's own buffers would pick the wrong slot, so such a
// shader stays refused, as every one was before. This replaces the profile key tex_dyn_slots, which loaded every such shader of the games that set it.
// DM_VK_TEX_DYN: unset = the proof, 1 = load every such shader without it (the key's old on, for every game), 0 = refuse every one (the key's old off). The loaded ones are logged, the first 16 and then each power of two; the ctl stats line counts both
static _Atomic unsigned g_dyn_ok, g_dyn_no;
unsigned vka_shader_dyn_count(int proven) { return proven ? atomic_load(&g_dyn_ok) : atomic_load(&g_dyn_no); }
static const char *dyn_refusal(const vka_shlib *L, const dmsh_vk_entry *e, const dmsh_vk_bind *b) {
    static _Thread_local char why[224];
    uint32_t dyn[16]; int nd = 0, c2 = -1;
    for (unsigned i = 0; i < e->bind_count; i++) {
        if ((b[i].kind == DMSH_VK_KIND_TEX_DYN || b[i].kind == DMSH_VK_KIND_SAMP_DYN) && nd < 16) dyn[nd++] = b[i].binding;
        if (b[i].kind == DMSH_VK_KIND_DRVCB && b[i].reg == 2 && b[i].set == DMSH_VK_SET_DRAW) c2 = b[i].binding;
    }
    if (!nd) return NULL;
    int mode = SHADER_CFG_GET(tex_dyn, -1);
    if (mode == 0) return "dynamic texture handles (DM_VK_TEX_DYN=0)";
    if (mode == 1) return NULL;
    const dmsh_vk_module *m = vka_shlib_module(L, e, DMSH_VK_MOD_BASE);
    size_t nb = 0; char err[96]; uint32_t *w = m ? vka_shlib_spirv(L, m, &nb, err, sizeof err) : NULL;
    if (!w) return NULL;   // no module to read: refused for that below
    int sites = 0, no = 0; uint32_t offs[16]; char r[160];
    int ok = vkds_prove(w, nb / 4, c2, dyn, nd, &sites, offs, &no, r, sizeof r);
    free(w);
    if (ok == 1) {
        unsigned k = atomic_fetch_add(&g_dyn_ok, 1) + 1;
        if (k <= 16 || !(k & (k - 1))) {
            char o[112] = ""; size_t n = 0;
            for (int i = 0; i < no && n + 8 < sizeof o; i++) n += (size_t)snprintf(o + n, sizeof o - n, "%s%#x", i ? " " : "", offs[i]);
            VLOG("tex_dyn: %s shader %016llx: its dynamic texture handles come from c2's tables (%d array reads, c2 bytes %s): loaded with slot indices (%u such shaders so far)",
                 stage_name(e->stage), (unsigned long long)e->key, sites, no ? o : "none", k);
        }
        return NULL;
    }
    atomic_fetch_add(&g_dyn_no, 1);
    snprintf(why, sizeof why, "dynamic texture handles not proven to come from c2's tables (%s)", r);
    return why;
}
// What the replay cannot run yet, decided once per shader: refused shaders keep their entry, so the draws that use them are skipped and counted
static const char *refusal(const vka_shlib *L, const dmsh_vk_entry *e) {
    if (e->flags & (DMSH_VK_F_NV_PASSTHROUGH | DMSH_VK_F_NV_VIEWPORT)) return "NV-only geometry passthrough / viewport mask (a library built before the gs_passthrough answer)";
    if (e->flags & DMSH_VK_F_INTERLOCK) return "fragment shader interlock";
    if (e->stage == DMSH_VK_STAGE_GS && !V.geom) return "a geometry shader on a device without geometryShader";
    if ((e->stage == DMSH_VK_STAGE_TCS || e->stage == DMSH_VK_STAGE_TES) && !V.tess) return "a tessellation shader on a device without tessellationShader";
    // NVN2 task and mesh programs, and the pixel shaders that read their per-primitive outputs (valid only in a mesh pipeline): only with VK_EXT_mesh_shader (vka_dev.c)
    if ((e->stage == DMSH_VK_STAGE_TS || e->stage == DMSH_VK_STAGE_MS || (e->flags & DMSH_VK_F_MESH_PRIM)) && !V.mesh && !V.memu) return "a task / mesh shader (or a pixel shader of their per-primitive outputs) on a device without VK_EXT_mesh_shader (or DM_VK_MESH=0)";
    if (e->stage == DMSH_VK_STAGE_TS && !V.task && !V.memu) return "a task shader on a device with mesh shaders but without taskShader";
    if (e->stage == DMSH_VK_STAGE_TS || e->stage == DMSH_VK_STAGE_MS) {   // the workgroup (the entry's local) within the device's limit
        uint64_t inv = (uint64_t)e->local[0] * e->local[1] * e->local[2];
        if (!inv || inv > (V.memu ? V.props.limits.maxComputeWorkGroupInvocations : e->stage == DMSH_VK_STAGE_TS ? V.task_inv : V.mesh_inv)) return "a task / mesh workgroup larger than the device's (maxTaskWorkGroupInvocations / maxMeshWorkGroupInvocations)";
    }
    const dmsh_vk_bind *b = vka_shlib_binds(L, e);
    for (unsigned i = 0; i < e->bind_count; i++) if (b[i].kind == DMSH_VK_KIND_UNKNOWN) return "a binding the build could not place";
    return dyn_refusal(L, e, b);
}
// A pixel shader drawn behind another mesh module than its own (vka_draw.c mesh_cut's depth draw): its base module with the inputs moved or made constant by map
// (vka_spv_input_remap), as a shader of its own (another key, so neither the pipeline table nor the prewarm list takes it for the library's shader). Made once per
// (shader, map); NULL when the rewrite refuses it (logged)
vka_shader *vka_shader_remap(vka_shader *s, uint64_t map) {
    static struct { vka_shader *s, *v; uint64_t map; } cache[32]; static int ncache; static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
    if (!s || s->e->stage != DMSH_VK_STAGE_FS) return NULL;
    pthread_mutex_lock(&mu);
    for (int i = 0; i < ncache; i++) if (cache[i].s == s && cache[i].map == map) { vka_shader *v = cache[i].v; pthread_mutex_unlock(&mu); return v; }
    vka_shader *v = NULL; PnModuleMade o = {0};
    VkShaderModule mod = ncache < 32 ? recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_REMAPPED, .map = map}, &o) : VK_NULL_HANDLE;
    if (mod && (v = calloc(1, sizeof *v))) {
        *v = *s; memset(v->mods, 0, sizeof v->mods); v->mods[DMSH_VK_MOD_BASE] = mod;
        v->vin = v->fout = NULL; v->img = NULL; v->tex = NULL; v->gslink = NULL; v->gs_claim = VK_NULL_HANDLE;
        v->key = s->key ^ 0x52454d41505f5053ull ^ map * 0x9E3779B97F4A7C15ull;   // ("REMAP_PS"): no library key
        VLOG("pixel shader %016llx for another mesh module: inputs at locations %#x moved, at %#x made (0, 0, 0, 1) (map %016llx)", (unsigned long long)s->key, o.moved, o.constant, (unsigned long long)map);
    } else {
        static int full;   // past a full cache every call refuses again (no module is read): logged a few times
        if (mod) vk.vkDestroyShaderModule(V.dev, mod, NULL);
        if (ncache < 32 || full++ < 8)
            VRED("pixel shader %016llx: its inputs not moved for another mesh module (map %016llx): %s",
                 (unsigned long long)s->key, (unsigned long long)map,
                 o.why[0] ? o.why : ncache >= 32 ? "too many such shaders" : "nothing to move");
    }
    if (ncache < 32) { cache[ncache].s = s; cache[ncache].map = map; cache[ncache++].v = v; }
    pthread_mutex_unlock(&mu);
    return v;
}
VkShaderModule vka_shader_module(vka_shader *s, int variant) {
    if (variant < 0 || variant > VKA_MOD_CENTROID_INPUT) return VK_NULL_HANDLE;
    VkShaderModule cached = __atomic_load_n(&s->mods[variant], __ATOMIC_ACQUIRE);
    if (cached) return cached;
    const dmsh_vk_module *m = vka_shlib_module(s->lib, s->e, variant == VKA_MOD_CENTROID_INPUT ? DMSH_VK_MOD_UINT_MIXED : variant); // PEANUTS (PR #164)
    if (!m && variant == DMSH_VK_MOD_DUAL) {
        if (s->e->stage != DMSH_VK_STAGE_FS || (s->e->fout_mask & 3u) != 3u ||
            __atomic_load_n(&s->dual_fail, __ATOMIC_ACQUIRE))
            return VK_NULL_HANDLE;
        PnModuleMade d;
        VkShaderModule mod = recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_DUAL_SOURCE}, &d);
        if (!mod) {
            __atomic_store_n(&s->dual_fail, 1, __ATOMIC_RELEASE);
            static _Atomic int nf;
            if (atomic_fetch_add(&nf, 1) < 8)
                VLOG("pixel shader %016llx: runtime dual-source variant skipped (%s)", (unsigned long long)s->key, d.why);
            return VK_NULL_HANDLE;
        }
        pthread_mutex_lock(&g_mu);
        VkShaderModule had = __atomic_load_n(&s->mods[DMSH_VK_MOD_DUAL], __ATOMIC_RELAXED);
        if (had) {
            pthread_mutex_unlock(&g_mu);
            vk.vkDestroyShaderModule(V.dev, mod, NULL);
            return had;
        }
        __atomic_store_n(&s->mods[DMSH_VK_MOD_DUAL], mod, __ATOMIC_RELEASE);
        pthread_mutex_unlock(&g_mu);
        static _Atomic int okc;
        if (atomic_fetch_add(&okc, 1) < 16)
            VLOG("pixel shader %016llx: runtime dual-source variant made (Location 1 -> Location 0 Index 1)",
                 (unsigned long long)s->key);
        return mod;
    }
    if (!m) return VK_NULL_HANDLE;
    PnModuleMade o;
    VkShaderModule mod = recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_LIBRARY, .variant = variant}, &o);
    if (!mod) {
        static _Atomic int n;
        if (!o.refused && !o.bytes) return VK_NULL_HANDLE;   // its texel atomics are not where the layout has them
        if (o.bytes) snprintf(o.why + strlen(o.why), sizeof o.why - strlen(o.why), " (variant %u of %016llx)", m->variant, (unsigned long long)s->key);
        if (atomic_fetch_add(&n, 1) < 8) VRED("shader %016llx variant %d: %s", (unsigned long long)s->key, variant, o.why);
        return VK_NULL_HANDLE;
    }
    pthread_mutex_lock(&g_mu);
    VkShaderModule had = __atomic_load_n(&s->mods[variant], __ATOMIC_RELAXED);
    if (had) {
        pthread_mutex_unlock(&g_mu);
        vk.vkDestroyShaderModule(V.dev, mod, NULL);
        return had;
    }
    __atomic_store_n(&s->mods[variant], mod, __ATOMIC_RELEASE);
    if (variant == VKA_MOD_CENTROID_INPUT) VLOG("pixel shader %016llx: input at location %d interpolated at the centroid (profile centroid_input)", (unsigned long long)s->key, vka_shader_centroid_loc(s->key));
    pthread_mutex_unlock(&g_mu);
    return mod;
}
int vka_shader_has_dual(vka_shader *s) {
    if (!s || s->e->stage != DMSH_VK_STAGE_FS) return 0;
    if (vka_shlib_module(s->lib, s->e, DMSH_VK_MOD_DUAL)) return 1;
    return vka_shader_module(s, DMSH_VK_MOD_DUAL) != VK_NULL_HANDLE;
}
// A geometry shader that writes memory, with those writes made by one run per primitive
VkShaderModule vka_shader_gs_module(vka_shader *s) {
    if (s->gs_fx <= 0) return VK_NULL_HANDLE;
    VkShaderModule cached = __atomic_load_n(&s->gs_claim, __ATOMIC_ACQUIRE);
    if (cached) return cached;
    PnModuleMade o;
    VkShaderModule mod = recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_CLAIMED, .claim = true}, &o);
    if (!mod) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("geometry shader %016llx: module with the claim not made: %s", (unsigned long long)s->key, o.why); return VK_NULL_HANDLE; }
    pthread_mutex_lock(&g_mu);
    VkShaderModule had = __atomic_load_n(&s->gs_claim, __ATOMIC_RELAXED);
    if (had) {
        pthread_mutex_unlock(&g_mu);
        vk.vkDestroyShaderModule(V.dev, mod, NULL);
        return had;
    }
    __atomic_store_n(&s->gs_claim, mod, __ATOMIC_RELEASE);
    pthread_mutex_unlock(&g_mu);
    return mod;
}
// A task or mesh shader's base module with its specialization constants folded, made once per GL depth; VK_NULL_HANDLE: the module needs none, its pipelines take the base module and
// VkSpecializationInfo
VkShaderModule vka_shader_spec_module(vka_shader *s, int gl) {
    gl = gl != 0;
    pthread_mutex_lock(&g_mu); VkShaderModule have = s->frz[gl]; int none = s->frz_none; pthread_mutex_unlock(&g_mu);
    if (have || none) return have;
    PnModuleMade o;
    VkShaderModule mod = recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_FOLDED, .gl = gl}, &o);
    static _Atomic int refused, folded;
    if (mod && atomic_fetch_add(&folded, 1) < 4)
        VLOG("%s shader %016llx: specialization constants folded into the module (GL depth %d), so its subgroup lanes read right", stage_name(s->e->stage), (unsigned long long)s->key, gl);
    if (!mod && o.bytes && atomic_fetch_add(&refused, 1) < 8)
        VRED("%s shader %016llx: module with its specialization constants folded not made (%s): its subgroup lanes read 0 on Qualcomm's driver", stage_name(s->e->stage), (unsigned long long)s->key, o.why);
    pthread_mutex_lock(&g_mu);
    if (!mod) s->frz_none = 1;
    else if (s->frz[gl]) { VkShaderModule had = s->frz[gl]; pthread_mutex_unlock(&g_mu); vk.vkDestroyShaderModule(V.dev, mod, NULL); return had; }
    else s->frz[gl] = mod;
    pthread_mutex_unlock(&g_mu);
    return mod;
}

// A geometry shader's module for one vertex / pixel pair: outputs added for the pixel inputs it does not write. Made once per pair (and claim choice), kept for the process.
// VK_NULL_HANDLE: nothing to add, or not made (logged): the caller's module as before
struct vka_gslink { struct vka_gslink *next; uint64_t vs, fs; int claim; VkShaderModule mod; };
VkShaderModule vka_shader_gs_link_module(vka_shader *gs, vka_shader *vs, vka_shader *fs, int claim) {
    if (!gs || !vs || !fs) return VK_NULL_HANDLE;
    pthread_mutex_lock(&g_mu);
    for (struct vka_gslink *l = gs->gslink; l; l = l->next) if (l->vs == vs->key && l->fs == fs->key && l->claim == claim) { VkShaderModule m = l->mod; pthread_mutex_unlock(&g_mu); return m; }
    pthread_mutex_unlock(&g_mu);
    PnModuleMade o;
    PnModuleShader g = words_of(gs), v = words_of(vs), f = words_of(fs);
    VkShaderModule mod = words_module(pn_module_words(&g, &(PnModuleRecipe){.kind = PN_MODULE_LINKED, .claim = claim != 0}, &v, &f, NULL, 0, &o), &o);
    if (mod) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 16) VLOG("geometry shader %016llx: outputs added for pixel shader %016llx's inputs it does not write: locations %#x copied from vertex shader %016llx, %#x null (vka_spv_gs_link)",
                                                                       (unsigned long long)gs->key, (unsigned long long)fs->key, o.moved, (unsigned long long)vs->key, o.constant); }
    else if (o.why[0]) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("geometry shader %016llx with pixel shader %016llx: inputs it does not write not added (%s); a driver may refuse the pipeline", (unsigned long long)gs->key, (unsigned long long)fs->key, o.why); }
    pthread_mutex_lock(&g_mu);
    for (struct vka_gslink *l = gs->gslink; l; l = l->next) if (l->vs == vs->key && l->fs == fs->key && l->claim == claim) {
        VkShaderModule had = l->mod; pthread_mutex_unlock(&g_mu); if (mod && mod != had) vk.vkDestroyShaderModule(V.dev, mod, NULL); return had; }
    struct vka_gslink *l = malloc(sizeof *l);
    if (l) { *l = (struct vka_gslink){gs->gslink, vs->key, fs->key, claim, mod}; gs->gslink = l; }
    pthread_mutex_unlock(&g_mu);
    return mod;
}
// The base vertex module with the inputs of umask / smask retyped (vka_spvpatch.c): made once per pair of masks, kept for the process like the base module
struct vka_vinmod { struct vka_vinmod *next; uint32_t u, s; VkShaderModule mod; };
VkShaderModule vka_shader_vin_module(vka_shader *s, uint32_t umask, uint32_t smask) {
    pthread_mutex_lock(&g_mu);
    for (struct vka_vinmod *v = s->vin; v; v = v->next) if (v->u == umask && v->s == smask) { VkShaderModule m = v->mod; pthread_mutex_unlock(&g_mu); return m; }
    pthread_mutex_unlock(&g_mu);
    PnModuleMade o;
    VkShaderModule mod = recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_INPUTS, .u = umask, .s = smask}, &o);
    int own = mod != VK_NULL_HANDLE;   // own: made here (the base module of the fallback is the shader's, never destroyed)
    if (!mod) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("vertex shader %016llx: inputs %#x (uint) / %#x (int) not retyped: %s; the base module reads them as floats", (unsigned long long)s->key, umask, smask, o.why);
                mod = vka_shader_module(s, DMSH_VK_MOD_BASE); }
    // Two threads (the frame path and a prewarm or optimizer thread) may have made it at once: the first one in the list wins, the other's module is destroyed
    pthread_mutex_lock(&g_mu);
    for (struct vka_vinmod *x = s->vin; x; x = x->next) if (x->u == umask && x->s == smask) {
        VkShaderModule w = x->mod; pthread_mutex_unlock(&g_mu);
        if (own && mod != w) vk.vkDestroyShaderModule(V.dev, mod, NULL);   // (no pipeline was made from it: it never left this function)
        return w; }
    struct vka_vinmod *v = malloc(sizeof *v); *v = (struct vka_vinmod){s->vin, umask, smask, mod}; s->vin = v;
    pthread_mutex_unlock(&g_mu);
    return mod;
}
// The base pixel module with the float outputs of umask / smask retyped for integer attachments (vka_spvpatch.c vka_spv_fout_retype): made once per pair of masks, as the vertex ones
VkShaderModule vka_shader_fout_module(vka_shader *s, uint32_t umask, uint32_t smask) {
    pthread_mutex_lock(&g_mu);
    for (struct vka_vinmod *v = s->fout; v; v = v->next) if (v->u == umask && v->s == smask) { VkShaderModule m = v->mod; pthread_mutex_unlock(&g_mu); return m; }
    pthread_mutex_unlock(&g_mu);
    PnModuleMade o;
    VkShaderModule mod = recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_OUTPUTS, .u = umask, .s = smask}, &o);
    int own = mod != VK_NULL_HANDLE;
    if (!mod) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("pixel shader %016llx: outputs %#x (uint) / %#x (int) not retyped for their integer targets: %s; the base module, whose float outputs those targets do not take", (unsigned long long)s->key, umask, smask, o.why);
                mod = vka_shader_module(s, DMSH_VK_MOD_BASE); }
    else { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VLOG("pixel shader %016llx: float outputs %#x (uint) / %#x (int) retyped for their integer targets (their bits written as they are)", (unsigned long long)s->key, umask, smask); }
    pthread_mutex_lock(&g_mu);
    for (struct vka_vinmod *x = s->fout; x; x = x->next) if (x->u == umask && x->s == smask) {
        VkShaderModule had = x->mod; pthread_mutex_unlock(&g_mu);
        if (own && mod != had) vk.vkDestroyShaderModule(V.dev, mod, NULL);
        return had; }
    struct vka_vinmod *v = malloc(sizeof *v);
    if (v) { *v = (struct vka_vinmod){s->fout, umask, smask, mod}; s->fout = v; }
    pthread_mutex_unlock(&g_mu);
    return mod;
}
// A compute module with the float storage images at bindings of umask / smask retyped as uint / int images (vka_spvpatch.c vka_spv_img_retype), for integer textures bound
// there: made once per pair of masks from the module the pipeline would use (as vka_shader_cs_module). VK_NULL_HANDLE when it cannot be made (logged): the caller
// keeps the base pipeline, whose bound views read the bits as floats (vka_tex.c class_twin)
static _Atomic uint64_t g_imgf_made, g_imgf_refused;   // compute modules with integer images made float images (vka_spv_img_floatize), and those it refused
void vka_shader_imgfloat_counts(unsigned *made, unsigned *refused) { *made = (unsigned)atomic_load(&g_imgf_made); *refused = (unsigned)atomic_load(&g_imgf_refused); }
struct vka_imgmod { struct vka_imgmod *next; uint64_t u, s, f, h4, h2; VkShaderModule mod; };
// fmask / h4mask / h2mask: integer storage images bound to float textures made float images first (vka_spv_img_floatize)
VkShaderModule vka_shader_img_module(vka_shader *s, uint64_t umask, uint64_t smask, uint64_t fmask, uint64_t h4mask, uint64_t h2mask) {
#define SAME(v) ((v)->u == umask && (v)->s == smask && (v)->f == fmask && (v)->h4 == h4mask && (v)->h2 == h2mask)
    pthread_mutex_lock(&g_mu);
    for (struct vka_imgmod *v = s->img; v; v = v->next) if (SAME(v)) { VkShaderModule m = v->mod; pthread_mutex_unlock(&g_mu); return m; }   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    pthread_mutex_unlock(&g_mu);
    PnModuleMade o;
    VkShaderModule mod = recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_IMAGES, .u = umask, .s = smask, .f = fmask, .h4 = h4mask, .h2 = h2mask}, &o);
    if (!mod && !o.refused && !o.bytes && o.atomics != s->tbuf_ssbo_mask) return VK_NULL_HANDLE;   // its texel atomics are not where the layout has them
    if (fmask) {   // integer images read as float images (vka_spv_img_floatize): counted, said at the 1st, 2nd, 4th, 8th... module, so a run shows which games it reaches
        uint64_t k = atomic_fetch_add(mod ? &g_imgf_made : &g_imgf_refused, 1) + 1;
        if (k == 1 || !(k & (k - 1)))
            VLOG("integer storage images read as float images: %llu compute module%s %s (this one %016llx, bindings %#llx, raw RGBA16F %#llx, raw RG16F %#llx%s%s; DM_VK_IMG_FLOAT=0 off)",
                 (unsigned long long)k, k == 1 ? "" : "s", mod ? "made" : "refused, the integer images kept", (unsigned long long)s->key, (unsigned long long)fmask,
                 (unsigned long long)h4mask, (unsigned long long)h2mask, mod ? "" : ": ", mod ? "" : o.why);
    }
    { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 16) {
        if (mod) VLOG("compute shader %016llx: images and textures at bindings %#llx (uint) / %#llx (int) retyped for the integer textures bound there, %#llx (float; raw RGBA16F %#llx, RG16F %#llx) for the float ones (their bits read and written as on the Switch)",
                      (unsigned long long)s->key, (unsigned long long)umask, (unsigned long long)smask, (unsigned long long)fmask, (unsigned long long)h4mask, (unsigned long long)h2mask);
        else VRED("compute shader %016llx: images and textures at bindings %#llx (uint) / %#llx (int) / %#llx (float) not retyped for the textures bound there: %s; the base module, which reads them through views of the declared class",
                  (unsigned long long)s->key, (unsigned long long)umask, (unsigned long long)smask, (unsigned long long)fmask, o.why); } }   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    pthread_mutex_lock(&g_mu);
    for (struct vka_imgmod *x = s->img; x; x = x->next) if (SAME(x)) {   // fmask / h4mask / h2mask (vka_spv_img_floatize)
        VkShaderModule had = x->mod; pthread_mutex_unlock(&g_mu);
        if (mod && mod != had) vk.vkDestroyShaderModule(V.dev, mod, NULL);
        return had; }
    struct vka_imgmod *v = malloc(sizeof *v);
    if (v) { *v = (struct vka_imgmod){s->img, umask, smask, fmask, h4mask, h2mask, mod}; s->img = v; }   // fmask / h4mask / h2mask (vka_spv_img_floatize)
    pthread_mutex_unlock(&g_mu);
    return mod;
#undef SAME   // fmask / h4mask / h2mask (vka_spv_img_floatize)
}
// A graphics stage's module with its float textures and images at the bindings of tex_u / tex_s (of its binding range) retyped as uint / int (vka_spv_img_retype), for
// integer texture views bound there (an R16G16_UINT, R32_UINT or RGBA8_UINT view: the hardware hands the shader their integer bits, and a float view of the same size,
// class_twin, converts them). Made on top of what the pipeline would use: the library variant, the vertex input or pixel output retype, the folded specialization constants.
// Made once per key; VK_NULL_HANDLE when it cannot be made (logged once per shader): the caller keeps the module without it
struct vka_texmod { struct vka_texmod *next; vka_texmod_key k; VkShaderModule mod; };
int vka_shader_tex_range(const vka_shader *s) {
    int st = s->e->stage;
    return st == DMSH_VK_STAGE_TS ? DMSH_VK_STAGE_TCS : st == DMSH_VK_STAGE_MS || st == DMSH_VK_STAGE_CS ? DMSH_VK_STAGE_VS : st;
}
VkShaderModule vka_shader_tex_module(vka_shader *s, const vka_texmod_key *key) {
    vka_texmod_key k; memset(&k, 0, sizeof k); k.variant = key->variant; k.vin_u = key->vin_u; k.vin_s = key->vin_s; k.fout_u = key->fout_u; k.fout_s = key->fout_s;
    k.frz = key->frz; k.tex_u = key->tex_u; k.tex_s = key->tex_s;
    pthread_mutex_lock(&g_mu);
    for (struct vka_texmod *v = s->tex; v; v = v->next) if (!memcmp(&v->k, &k, sizeof k)) { VkShaderModule m = v->mod; pthread_mutex_unlock(&g_mu); return m; }
    pthread_mutex_unlock(&g_mu);
    PnModuleMade o;
    VkShaderModule mod = recipe_module(s, (PnModuleRecipe){.kind = PN_MODULE_TEXTURES, .variant = k.variant, .vin_u = k.vin_u, .vin_s = k.vin_s, .fout_u = k.fout_u, .fout_s = k.fout_s,
                                                           .gl = k.frz, .u = k.tex_u, .s = k.tex_s}, &o);
    if (!mod && !o.refused && !o.bytes && o.atomics != s->tbuf_ssbo_mask) return VK_NULL_HANDLE;   // its texel atomics are not where the layout has them
    { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 32) {
        if (mod) VLOG("%s shader %016llx: textures at bindings %#llx (uint) / %#llx (int) of its range retyped for the integer texture views bound there (variant %d; their bits read as they are)",
                      stage_name(s->e->stage), (unsigned long long)s->key, (unsigned long long)k.tex_u, (unsigned long long)k.tex_s, k.variant);
        else VRED("%s shader %016llx: textures at bindings %#llx (uint) / %#llx (int) not retyped for their integer texture views: %s; read through float views of the same size, which convert them",
                  stage_name(s->e->stage), (unsigned long long)s->key, (unsigned long long)k.tex_u, (unsigned long long)k.tex_s, o.why); } }
    pthread_mutex_lock(&g_mu);
    for (struct vka_texmod *x = s->tex; x; x = x->next) if (!memcmp(&x->k, &k, sizeof k)) {
        VkShaderModule had = x->mod; pthread_mutex_unlock(&g_mu);
        if (mod && mod != had) vk.vkDestroyShaderModule(V.dev, mod, NULL);
        return had; }
    struct vka_texmod *v = malloc(sizeof *v);
    if (v) { v->next = s->tex; v->k = k; v->mod = mod; s->tex = v; }
    pthread_mutex_unlock(&g_mu);
    return mod;
}
static size_t sh_destroy_detached(sh_detached *d) {
    VkShaderModule stk[16], *heap = NULL;
    size_t n = 0, cap = sizeof stk / sizeof *stk, extra = 0;
    for (size_t v = 0; v < sizeof d->mods / sizeof *d->mods; v++) sh_mod_push(stk, &heap, &n, &cap, d->mods[v]);
    sh_mod_push(stk, &heap, &n, &cap, d->gs_claim);
    sh_mod_push(stk, &heap, &n, &cap, d->frz[0]);
    sh_mod_push(stk, &heap, &n, &cap, d->frz[1]);
    for (struct vka_vinmod *v = d->vin; v; ) {
        struct vka_vinmod *nx = v->next;
        if (!sh_mod_push(stk, &heap, &n, &cap, v->mod)) { sh_destroy_mod(v->mod); extra++; }
        free(v);
        v = nx;
    }
    for (struct vka_vinmod *v = d->fout; v; ) {
        struct vka_vinmod *nx = v->next;
        if (!sh_mod_push(stk, &heap, &n, &cap, v->mod)) { sh_destroy_mod(v->mod); extra++; }
        free(v);
        v = nx;
    }
    for (struct vka_imgmod *v = d->img; v; ) {
        struct vka_imgmod *nx = v->next;
        if (!sh_mod_push(stk, &heap, &n, &cap, v->mod)) { sh_destroy_mod(v->mod); extra++; }
        free(v);
        v = nx;
    }
    for (struct vka_texmod *v = d->tex; v; ) {
        struct vka_texmod *nx = v->next;
        if (!sh_mod_push(stk, &heap, &n, &cap, v->mod)) { sh_destroy_mod(v->mod); extra++; }
        free(v);
        v = nx;
    }
    for (struct vka_gslink *v = d->gslink; v; ) {
        struct vka_gslink *nx = v->next;
        if (!sh_mod_push(stk, &heap, &n, &cap, v->mod)) { sh_destroy_mod(v->mod); extra++; }
        free(v);
        v = nx;
    }
    VkShaderModule *arr = heap ? heap : stk;
    for (size_t i = 0; i < n; i++) sh_destroy_mod(arr[i]);
    free(heap);
    return n + extra;
}
int vka_shader_fout_retyped(vka_shader *s, uint32_t umask, uint32_t smask) {
    VkShaderModule m = vka_shader_fout_module(s, umask, smask);
    return m && m != vka_shader_module(s, DMSH_VK_MOD_BASE);
}
// resolution scale (DM_RES_SCALE, vka_tex.c vka_resscale.inc): what a shader made while it is on does with the translator's scale code: rs_fetch
// (it reads render_scale[1 + i]: vka_draw.c rs_fetch_fix brings its 2D textures to one scale), and the counts of the `res scale:` statistics line. A shader that
// fetches or sizes an image by pixel through no helper at all (texture arrays, pool reads, other shapes) reads a scaled image at the wrong texels: the first 16 are named
static unsigned rs_scan(vka_shader *s, const uint32_t *w, size_t nb) {
    uint32_t bind = UINT32_MAX;
    for (uint32_t k = 0; k < s->e->bind_count; k++) if (s->b[k].kind == DMSH_VK_KIND_SUPPORT && s->b[k].set == DMSH_VK_SET_DRAW) bind = s->b[k].binding;
    unsigned fl = vkrs_spv_scan(w, nb / 4, bind, &s->rs_fb);
    return fl;
}
static void rs_note(vka_shader *s, unsigned fl) {
    s->rs_fetch = (fl & VKRS_SPV_TEX) != 0;
    atomic_fetch_add(&vka_rs_sh[0], 1);
    if (fl & VKRS_SPV_TEX) atomic_fetch_add(&vka_rs_sh[1], 1);
    if ((fl & VKRS_SPV_PIXEL) && !(fl & VKRS_SPV_TEX) && atomic_fetch_add(&vka_rs_sh[2], 1) < 16)
        VLOG("res scale: %s shader %016llx fetches from or sizes an image by pixel with no scale helper (a texture array, a pool read or a shape the translator does not scale): a scaled image it reads that way is read at the texture's coordinates",
             stage_name(s->e->stage), (unsigned long long)s->key);
}
// PEANUTS end
// PEANUTS begin: a geometry module that declares MultiViewport (the packer adds it for a ViewportIndex output, vk_android_spv.py geometry_viewport_cap) needs the device's
// multiViewport feature, which vka_dev.c enables only where the device has it (Mali's stock driver does not): there the shader is refused like any other it cannot run
static int gs_multi_vp(const uint32_t *w, size_t nb) {
    return pn_pso_has_cap(w, nb / 4, 57);
}
// PEANUTS end
static _Atomic uint64_t g_idecl;   // PEANUTS: the shaders that declare an image's format (vka_shader_make's log at 1, 2, 4, 8, ...; ctl stats: vka_shader_imgdecl_count)
unsigned vka_shader_imgdecl_count(void) { return (unsigned)atomic_load(&g_idecl); }   // PEANUTS: the exact total, for the ctl stats line (vka_ctl.c)
vka_shader *vka_shader_make(const vka_shlib *L, uint64_t key) {
    pthread_mutex_lock(&g_mu);
    shent *h = sh_find(key, L);
    if (h) { vka_shader *s = h->sh; pthread_mutex_unlock(&g_mu); return s->bad ? NULL : s; }
    pthread_mutex_unlock(&g_mu);
    vka_shader *s = calloc(1, sizeof *s); s->key = key; s->lib = L;
    const dmsh_vk_entry *e = vka_shlib_find(L, key);
    const char *why = NULL; char err[256] = "";
    if (!e) why = "not in the shader library";
    else {
        s->e = e; s->b = vka_shlib_binds(L, e); s->chash = vka_shlib_entry_hash(L, e);
        why = refusal(L, e);
        if (!why) pn_module_records(L, (const void **)&s->e, (const void **)&s->b);   // its arrays over tables of handles as their samplers, a compute shader's bindless images as one each
        const dmsh_vk_module *m = why ? NULL : vka_shlib_module(L, e, DMSH_VK_MOD_BASE);
        if (!why && !m) why = "no base module";
        // PEANUTS: the formats its shader images declare (vka_imgdecl.h), when it has any. Not on Qualcomm's driver (512.676, Adreno 740): an R32_UINT / R32G32_UINT view
        // puts that format in the image's format list, the driver then makes the image without UBWC, and Kirby Star Allies' G-buffer, drawn uncompressed, came out in five
        // vertical strips (DM_VK_UBWC=0 gives the same strips with no such view); the declared format's views stay off there (peanuts-docs/reference/rendering.md)
        // A compute shader's formats are read there too: img_retype (vka_draw.c) tells a raw access from a formatted one by them (vka_imgdecl.h vkid_float_rule)
        int idv = SHADER_CFG_GET(img_decl, -1);
        s->idecl_views = (uint8_t)((idv >= 0 ? idv : vka_hal_defaults()->img_decl) != 0);
        int deferred = V.memu && (e->stage == DMSH_VK_STAGE_TS || e->stage == DMSH_VK_STAGE_MS);
        int img = 0;
        if (m && (s->idecl_views || e->stage == DMSH_VK_STAGE_CS))
            for (uint32_t k = 0; k < s->e->bind_count; k++) img |= s->b[k].desc == VK_DESCRIPTOR_TYPE_STORAGE_IMAGE;
        // Inspect the decoded words before the chain rewrites them.
        size_t nb = 0;
        uint32_t *w = m && (!deferred || img) ? vka_shlib_spirv(L, m, &nb, err, sizeof err) : NULL;
        if (w && e->stage == DMSH_VK_STAGE_GS && !V.multi_vp && gs_multi_vp(w, nb)) why = "a geometry shader that writes ViewportIndex on a device without multiViewport";   // PEANUTS (gs_multi_vp)
        int rs = w && !why && !deferred && vka_rs_on();
        unsigned fl = rs ? rs_scan(s, w, nb) : 0;
        int nd = w && !why && img ? vkid_spv_scan(w, nb / 4, &s->idecl) : 0;
        memset(s->fcomp, 0xf, sizeof s->fcomp);
        if (deferred || why) free(w);
        else {
            PnModuleShader sh = {L, e, key, 0};
            PnModuleMade o = {.refused = true};
            snprintf(o.why, sizeof o.why, "%s", err);
            uint32_t *ready = w ? pn_module_words(&sh, &(PnModuleRecipe){.kind = PN_MODULE_LIBRARY, .variant = DMSH_VK_MOD_BASE}, NULL, NULL, w, nb / 4, &o) : NULL;
            free(w);
            s->tbuf_ssbo_mask = o.atomics;
            if (o.outputs_read) memcpy(s->fcomp, o.outputs, sizeof s->fcomp);   // a pixel shader's output components (the colour write mask: vka_draw.c)
            s->mods[DMSH_VK_MOD_BASE] = words_module(ready, &o);
            snprintf(err, sizeof err, o.bytes ? "%s (variant %u of %016llx)" : "%s", o.why, m->variant, (unsigned long long)key);
            if (!s->mods[DMSH_VK_MOD_BASE]) why = err;
        }
        if (rs && s->mods[DMSH_VK_MOD_BASE]) rs_note(s, fl);   // PEANUTS: DM_RES_SCALE: its use of the translator's scale code (above)
        if (!why && nd && s->idecl_views) {
            uint64_t k = atomic_fetch_add(&g_idecl, 1) + 1;   // which games it changes: the count at 1, 2, 4, 8, ...
            if (k == 1 || !(k & (k - 1))) VLOG("shader images in their declared format: %llu shaders declare one (this one %016llx, %d image%s; DM_VK_IMG_DECL=0 off)",
                (unsigned long long)k, (unsigned long long)key, nd, nd == 1 ? "" : "s");
        }
        if (!why && e->stage == DMSH_VK_STAGE_GS && SHADER_CFG_GET(gs_claim, true)) {   // memory writes: made once per primitive (vka_spv_gs_claim)
            PnModuleShader sh = words_of(s);
            PnModuleMade o;
            free(pn_module_words(&sh, &(PnModuleRecipe){.kind = PN_MODULE_CLAIMED}, NULL, NULL, NULL, 0, &o));
            s->gs_fx = o.writes;
            if (s->gs_fx < 0) VRED("geometry shader %016llx: memory writes not put under a claim (%s): drawn as it is, its writes repeated by the device's runs of each primitive", (unsigned long long)key, o.why);
            else if (s->gs_fx) VLOG("geometry shader %016llx: %d memory writes, made by one run per primitive (a claim word per primitive at set 0 binding %d)", (unsigned long long)key, s->gs_fx, VKA_GS_CLAIM_BINDING);
        }
        if (!why && e->c1_len) {   // the c1 bytes: a uniform buffer of their own, made once
            if (vka_static(e->c1_len, V.ub_align, &s->c1)) { memcpy(s->c1.ptr, vka_shlib_c1(L, e), e->c1_len); s->c1_len = e->c1_len; }
            else why = "no static memory for its c1 bytes";
        }
    }
    if (why) {
        s->bad = 1;
        static _Atomic int n; if (atomic_fetch_add(&n, 1) < 64) VRED("shader %016llx (%s): %s; its draws are skipped", (unsigned long long)key, e ? stage_name(e->stage) : "?", why);
    }
    pthread_mutex_lock(&g_mu);
    h = sh_find(key, L);
    if (h) { if (s->mods[0]) vk.vkDestroyShaderModule(V.dev, s->mods[0], NULL); free(s); s = h->sh; }   // another thread made it meanwhile
    else sh_put(key, L, s);
    pthread_mutex_unlock(&g_mu);
    return s->bad ? NULL : s;
}

// A shader of the game's library by key, the library loaded if it is not yet (the prewarm threads, vka_pso.c); NULL = no library, not in it, or refused
vka_shader *vka_shader_by_key(uint64_t key) {
    pthread_mutex_lock(&g_mu); int ok = lib_load(); pthread_mutex_unlock(&g_mu);
    if (ok && V.memu && !vka_shlib_find(&g_lib, key)) { vka_shader *d = vka_memu_by_key(key); if (d) return d; }   // a task / mesh shader's compute or vertex form (the prewarm list's)
    const vka_shlib *L = &g_lib; if (ok) lib_find(key, &L);   // or a mod's library (lib_find)
    return ok ? vka_shader_make(L, key) : NULL;   // L
}
// the keys of the library's entries of one stage (DMSH_VK_STAGE_*), at most max of them in out, in key order: how many the library has (more than max: only
// max written), -1 = no library. For the compute warm-up (vka_pso.c cw_main)
int vka_shader_lib_stage_keys(int stage, uint64_t *out, int max) {
    pthread_mutex_lock(&g_mu); int ok = lib_load(), n = 0;
    if (ok) n = pn_shlib_stage_keys((const uint8_t *)g_lib.ent, g_lib.h->entry_count, stage, out, max);
    pthread_mutex_unlock(&g_mu);
    return ok ? n : -1;
}
int vka_shader_lib_has(uint64_t key) { pthread_mutex_lock(&g_mu); int ok = lib_load(); pthread_mutex_unlock(&g_mu); const vka_shlib *L; return ok && lib_find(key, &L) != NULL; }   // lib_find
int vka_shader_memu_key(uint64_t key) {
    pthread_mutex_lock(&g_mu); int ok = lib_load(); pthread_mutex_unlock(&g_mu);
    if (!ok || vka_shlib_find(&g_lib, key)) return 0;
    static const uint64_t tag[3] = {VKA_MEMU_KEY_CS, VKA_MEMU_KEY_CS ^ VKA_MEMU_KEY_GL, VKA_MEMU_KEY_VS};
    for (int i = 0; i < 3; i++) {
        const dmsh_vk_entry *e = vka_shlib_find(&g_lib, key ^ tag[i]);
        if (e && (e->stage == DMSH_VK_STAGE_TS || e->stage == DMSH_VK_STAGE_MS)) return 1;
    }
    return 0;
}
// The pipeline cache's stamp (vka_pso.c, rt-pso/src/stamp.rs): key's entry in the game's library as a hash of its bytes (vka_shlib_entry_hash), 0 = not in it or no library
uint64_t vka_shader_content(uint64_t key) {
    pthread_mutex_lock(&g_mu); int ok = lib_load(); pthread_mutex_unlock(&g_mu);
    const dmsh_vk_entry *e = ok ? vka_shlib_find(&g_lib, key) : NULL;
    return e ? vka_shlib_entry_hash(&g_lib, e) : 0;
}
// The game library's shaders this run made (refused ones and derived shaders left out), with their entry hashes: malloc'd, *n of them (NULL, 0 = none)
PnStampEntry *vka_shader_made(size_t *n) {
    *n = 0;
    pthread_mutex_lock(&g_mu);
    PnStampEntry *out = g_lib_state > 0 && g_shn ? malloc(g_shn * sizeof *out) : NULL;
    for (size_t i = 0; out && i < g_shcap; i++) {
        const shent *h = &g_sh[i];
        if (h->sh && h->lib == &g_lib && !h->sh->bad && h->sh->e && h->sh->e->key == h->key && h->sh->chash) out[(*n)++] = (PnStampEntry){h->key, h->sh->chash};
    }
    pthread_mutex_unlock(&g_mu);
    return out;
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
typedef struct { uint64_t serial; vka_progsh ps; } prent;
static prent *g_pr; static size_t g_prcap, g_prn;
static prent *pr_find(uint64_t s) {
    if (!g_prcap) return NULL;
    for (size_t i = hslot(s, g_prcap);; i = (i + 1) & (g_prcap - 1)) { if (!g_pr[i].serial) return NULL; if (g_pr[i].serial == s) return &g_pr[i]; }
}
static void pr_put(uint64_t s, const vka_progsh *ps) {
    prent *e = pr_find(s); if (e) { e->ps = *ps; return; }
    if (2 * (g_prn + 1) > g_prcap) {
        size_t nc = g_prcap ? 2 * g_prcap : 1024; prent *n = calloc(nc, sizeof *n);
        for (size_t i = 0; i < g_prcap; i++) if (g_pr[i].serial && g_pr[i].serial != ~0ull) { size_t j = hslot(g_pr[i].serial, nc); while (n[j].serial) j = (j + 1) & (nc - 1); n[j] = g_pr[i]; }
        free(g_pr); g_pr = n; g_prcap = nc; size_t live = 0; for (size_t i = 0; i < nc; i++) live += n[i].serial != 0; g_prn = live;
    }
    size_t j = hslot(s, g_prcap); while (g_pr[j].serial && g_pr[j].serial != ~0ull) j = (j + 1) & (g_prcap - 1);
    if (!g_pr[j].serial) g_prn++;
    g_pr[j] = (prent){s, *ps};
}
void vka_prog_put(uint64_t serial, const vka_progsh *ps) { pthread_mutex_lock(&g_mu); pr_put(serial, ps); pthread_mutex_unlock(&g_mu); }
void gpb_prog_release(prog_t *p) {
    if (!p || !p->serial) return;
    pthread_mutex_lock(&g_mu); prent *e = pr_find(p->serial); if (e) { e->serial = ~0ull; memset(&e->ps, 0, sizeof e->ps); } pthread_mutex_unlock(&g_mu);   // a tombstone
}
// the program's shader parts are made in the background from now (vka_pso.c pf_main), not at its first draw. On the game's thread only the stage keys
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
    pthread_mutex_lock(&g_mu); int ok = lib_load(); pthread_mutex_unlock(&g_mu);
    if (!ok) return 0;
    for (unsigned i = 0; i < n && i < 6; i++) {
        uint64_t key = pn_shlib_key(md[i]);
        const vka_shlib *L; const dmsh_vk_entry *en = lib_find(key, &L);   // or a mod's library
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
// submission's programs before the replay draws them). Takes g_mu alone, holds it only for the copy and calls nothing that locks or logs while holding it. 0: not resolved yet (memory that holds no program is never)
int vka_prog_shaders_peek(const prog_t *p, vka_progsh *out) {
    memset(out, 0, sizeof *out);
    if (!p || !p->serial) return 0;
    pthread_mutex_lock(&g_mu); prent *e = pr_find(p->serial); if (e) *out = e->ps; pthread_mutex_unlock(&g_mu);
    return e != NULL;
}
// PEANUTS end
int vka_prog_shaders(const prog_t *p, vka_progsh *out) {
    memset(out, 0, sizeof *out);
    if (!p || !p->serial) return 0;
    pthread_mutex_lock(&g_mu); prent *e = pr_find(p->serial); if (e) *out = e->ps; pthread_mutex_unlock(&g_mu);
    if (e) return 1;
    // memory that is no program (finalized, freed or reused by the game; BindProgram records hold copies, nvn_progsnap.h): its stages are not read, its draws are skipped
    if (!nvn_prog_is_program(p)) {
        out->bad |= VKA_BAD_MISSING; static _Atomic int n;
        if (atomic_fetch_add(&n, 1) < 4) VRED("a draw names program memory that holds no program (magic %08x, serial %llu): its draws are skipped", p->magic, (unsigned long long)p->serial);
        return 1;
    }
    pthread_mutex_lock(&g_mu); int ok = lib_load(); pthread_mutex_unlock(&g_mu);
    if (!ok) return 0;
    for (unsigned i = 0; i < p->nstage && i < 6; i++) {   // (a program has at most 6 shaders: nvn_program.c nvnProgramSetShaders)
        uint8_t md[8];
        if (!prog_key(p, i, md)) {   // a stage without shader data (no control section): the program cannot draw
            out->bad |= VKA_BAD_MISSING; static _Atomic int n;
            if (atomic_fetch_add(&n, 1) < 8) VRED("program serial %llu stage %u has no shader data (no control section): its draws are skipped", (unsigned long long)p->serial, i);
            continue;
        }
        uint64_t key = pn_shlib_key(md);
        const vka_shlib *L; const dmsh_vk_entry *en = lib_find(key, &L);   // or a mod's library (lib_find)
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
