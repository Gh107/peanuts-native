// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The devices, switches and profiles the harness plays its libraries on, and what it asks of the shaders (generate.py). Every configuration
// runs in a process of its own: the replay decides much of this once.
static uint64_t rng;
static uint32_t rnd(void) {
    rng = rng * 6364136223846793005 + 1442695040888963407;
    return (uint32_t)(rng >> 33);
}
static uint32_t below(uint32_t n) { return rnd() % n; }
static int one_in(uint32_t n) { return !below(n); }
static uint32_t some(uint32_t bits) { return rnd() & rnd() & bits; }

#ifdef NEW
static VkShaderModule kept_module(const vka_shader *s, PnModuleRecipe r) {
    PnModuleShader sh = {s->lib, s->e, s->key, s->tbuf_ssbo_mask};
    return (VkShaderModule)pn_vkb_module(&sh, s->modules, &r);
}
// what only rt-vk-backend's pipelines ask for now (pipeline/describe.rs), asked as they do; the linked and the compute modules, the pins and the centroid are c_pipeline's alone
static void vka_shader_lib_advise_drop(void) { pn_played_advise_drop(); }   // (and the preparing step, pipeline/prepare.rs)
static void vka_shader_pp_allow_drop(int allow) { pn_vkb_modules_allow_drop(allow != 0); }
static void vka_shader_pp_pin(vka_shader *s) { if (s) pn_vkb_modules_hold(s->modules); }
static void vka_shader_pp_unpin(vka_shader *s) { if (s) pn_vkb_modules_release(s->modules); }
static VkShaderModule vka_shader_gs_module(vka_shader *s) { return s->gs_fx > 0 ? kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_CLAIMED, .claim = true}) : VK_NULL_HANDLE; }
static VkShaderModule vka_shader_spec_module(vka_shader *s, int gl) { return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_FOLDED, .gl = gl != 0}); }
static VkShaderModule vka_shader_vin_module(vka_shader *s, uint32_t u, uint32_t i) { return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_INPUTS, .u = u, .s = i}); }
static VkShaderModule vka_shader_img_module(vka_shader *s, uint64_t u, uint64_t i, uint64_t f, uint64_t h4, uint64_t h2) {
    return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_IMAGES, .u = u, .s = i, .f = f, .h4 = h4, .h2 = h2});
}
#endif

static vka_shlib game, mods, reads;   // the harness' own views of the libraries, to walk their keys
static uint64_t key_of(const vka_shlib *L) { return L->ent[below(L->h->entry_count)].key; }
static uint64_t any_key(void) { return key_of(one_in(6) ? &mods : &game); }

static void device(uint32_t at) {
    static const uint32_t stages[] = {VK_SHADER_STAGE_FRAGMENT_BIT | VK_SHADER_STAGE_COMPUTE_BIT, 0x3f, 0xff, VK_SHADER_STAGE_COMPUTE_BIT, 0};
    static const uint32_t sizes[][3] = {{64, 64, 64}, {128, 64, 128}, {128, 128, 128}, {16, 16, 16}, {32, 16, 32}, {32, 32, 32}, {64, 64, 128}};
    V.dev = (VkDevice)(uintptr_t)1;
    const uint32_t *size = sizes[at % 7];
    V.subgroup_size = size[0]; V.subgroup_min = size[1]; V.subgroup_max = size[2];
    V.subgroup_stages = stages[at / 7 % 5]; V.subgroup_req_stages = one_in(3) ? 0 : rnd() & 0xff;
#ifdef NEW
    V.subgroup_ops = below(2) ? VK_SUBGROUP_FEATURE_QUAD_BIT : 0;
#else
    V.subgroup_quad = below(2);
#endif
    V.props.limits.maxComputeSharedMemorySize = one_in(4) ? 16384 : 32768;
    V.props.limits.maxComputeWorkGroupInvocations = one_in(4) ? 128 : 1024;
    V.props.limits.maxVertexOutputComponents = 128; V.props.limits.maxFragmentInputComponents = 124;
    V.sb_align = 64; V.ub_align = 256;
    V.geom = !one_in(8); V.tess = !one_in(8); V.multi_vp = below(2); V.clip_dist = !one_in(4); V.demote = below(2);
    V.mesh = below(2); V.task = V.mesh && below(2); V.memu = !V.task && below(2); V.mesh_inv = V.task_inv = one_in(4) ? 16 : 256;
    vk.vkCreateShaderModule = make_module; vk.vkDestroyShaderModule = drop_module;
    vk.vkCreateBuffer = make_buffer; vk.vkGetBufferMemoryRequirements = buffer_needs;
    vk.vkAllocateMemory = allocate; vk.vkBindBufferMemory = bind_memory; vk.vkMapMemory = map;
    pool_slots = one_in(5) ? 0 : 1u << (10 + below(11)); pool_flags = one_in(4) ? 0 : below(4);
    quirks = one_in(3) ? PN_QUIRK_MALI_TEXEL_ATOMIC_WRAP : 0;
    vka_rs_q = one_in(4) ? 6 : 4;
}
static int switched(void) { return (int)below(3) - 1; }   // -1 the default, 0 off, 1 on
static void switches(void) {
    defaults.subgroup_pin = below(2); defaults.subgroup_gs = below(2); defaults.shuffle_lds = below(2); defaults.one_lane_profile = below(2);
    defaults.gs_fill = below(2); defaults.quad_shfl = below(2); defaults.guarded_log2 = below(2); defaults.img_decl = below(2);
    has_cfg = !one_in(5);
    cfg = pn_engine_config_default();
    struct PnShaderConfig *s = &cfg.shader;
#ifdef NEW
    s->memu_sink = false;
    s->half_bcast = 0;
#endif
    if (one_in(2)) {
        s->subgroup_pin = one_in(3) ? 0x30 : switched(); s->subgroup_gs = switched(); s->shuffle_lds = switched(); s->gs_fill = switched();
        s->quad_shfl = switched(); s->guarded_log2 = switched(); s->img_decl = switched(); s->tex_dyn = switched(); s->i64_addr_lower = switched();
        s->one_lane_mode = switched(); s->one_lane_nkeys = below(3);
        for (uint32_t i = 0; i < s->one_lane_nkeys; i++) s->one_lane_keys[i] = any_key();
        s->quad_deriv = !one_in(3); s->one_lane_base = !one_in(3); s->table_pool = !one_in(3); s->cs_img_ubo = !one_in(3); s->gmem_bypass = !one_in(3);
        s->fout_comps = !one_in(3); s->gs_claim = !one_in(3); s->pool_relay = (int)below(2); s->fold = (int)below(4);
    }
    g_profile.nsubgroup_one_lane = below(4);
    for (uint32_t i = 0; i < g_profile.nsubgroup_one_lane; i++) g_profile.subgroup_one_lane[i] = any_key();
    g_profile.ncentroid_input = 2 * below(8);
    for (uint32_t i = 0; i < g_profile.ncentroid_input; i += 2) {
        do g_profile.centroid_input[i] = key_of(&game); while (vka_shlib_find(&game, g_profile.centroid_input[i])->stage != DMSH_VK_STAGE_FS);
        g_profile.centroid_input[i + 1] = below(3);
    }
}

static void shown(const char *what, VkShaderModule m) { said("%s: %llu", what, (unsigned long long)(uintptr_t)m); }
static void state(const vka_shader *s) {   // what the draw path reads of a shader
    uint64_t was = sum;
    sum = 0xcbf29ce484222325;
    put(s->b, s->e->bind_count * sizeof *s->b); put(s->fcomp, sizeof s->fcomp); put(&s->rs_fb, sizeof s->rs_fb); put(&s->idecl, sizeof s->idecl);
    if (s->c1_len) put(s->c1.ptr, s->c1_len);
    uint64_t all = sum;
    sum = was;
    said("shader %016llx: %u records, claim %d, atomics %#llx, c1 %llu at %llu, hash %016llx, views %d fetch %d, %016llx", (unsigned long long)s->key, s->e->bind_count,
         s->gs_fx, (unsigned long long)s->tbuf_ssbo_mask, (unsigned long long)s->c1_len, (unsigned long long)s->c1.off, (unsigned long long)s->chash, s->idecl_views, s->rs_fetch,
         (unsigned long long)all);
}
static void asked(vka_shader *s) {
    int stage = s->e->stage;
    for (int v = -1; v <= VKA_MOD_CENTROID_INPUT + 1; v++) if (v == 0 || !one_in(3)) shown("variant", vka_shader_module(s, v));
    said("dual %d, range %d", vka_shader_has_dual(s), vka_shader_tex_range(s));
    for (int i = 0; i < 2; i++) shown("folded", vka_shader_spec_module(s, one_in(2)));
    for (int i = 0; i < 3; i++) {
        if (stage == DMSH_VK_STAGE_VS) shown("inputs", vka_shader_vin_module(s, some(0x7), some(0xf)));
        if (stage == DMSH_VK_STAGE_FS) {
            uint32_t u = some(0x7), t = some(0xf) & ~u;
            shown("outputs", vka_shader_fout_module(s, u, t));
            said("retyped %d", vka_shader_fout_retyped(s, u, t));
            uint64_t map = one_in(2) ? 0xfedcba9876543210 : 0xffffffffff543201 ^ below(8);
            vka_shader *r = vka_shader_remap(s, map);
            if (r) { said("remapped to %016llx", (unsigned long long)r->key); shown("remapped", vka_shader_module(r, DMSH_VK_MOD_BASE)); }
        }
        if (stage == DMSH_VK_STAGE_CS) {
            uint64_t u = some(0x3ff), t = some(0x3ff) & ~u, f = some(0x3ff) & ~u & ~t;
            shown("images", vka_shader_img_module(s, u, t, f, f & some(0x3ff), f & some(0x3ff)));
        }
        if (stage == DMSH_VK_STAGE_GS) shown("claimed", vka_shader_gs_module(s));
        vka_texmod_key k = {(int)below(4), 0, 0, 0, 0, switched(), some(0x7), 0};
        if (one_in(2)) k.variant = 0;
        k.tex_s = some(0x7) & ~k.tex_u;
        if (stage == DMSH_VK_STAGE_VS && one_in(2)) k.vin_u = some(0x3);
        if (stage == DMSH_VK_STAGE_FS && one_in(2)) k.fout_s = some(0x3);
        shown("textures", vka_shader_tex_module(s, &k));
    }
    if (stage == DMSH_VK_STAGE_CS || stage >= DMSH_VK_STAGE_TS) {
        size_t nb = 0;
        char err[256] = "";
        uint32_t *w = vka_shader_memu_words(s, &nb, err, sizeof err);
        said("compute form: %zu bytes, %s", w ? nb : 0, err);
        if (w) put(w, nb);
        free(w);
    }
}
static void programs(uint32_t serial) {
    static uint8_t control[0x100];
    prog_t p = {.magic = one_in(9) ? 1 : PROG_MAGIC, .nstage = 1 + below(3), .serial = one_in(9) ? 0 : 1 + serial % 5};
    for (uint32_t i = 0; i < p.nstage; i++) { p.sd[i].data = one_in(9) ? rnd() : any_key(); p.sd[i].control = one_in(9) ? NULL : control; }
    vka_progsh ps;
    said("known %d", vka_prog_shaders_peek(&p, &ps));
    int ok = vka_prog_shaders(&p, &ps);
    said("program %d: refused %#x", ok, ps.bad);
    for (int i = 0; i < VKA_NSTAGE; i++) if (ps.sh[i]) said("stage %d: %016llx", i, (unsigned long long)ps.sh[i]->key);
    gpb_prog_prefetch(&p);
    vka_shader *sh[VKA_NSTAGE] = {0};
    uint8_t md[6][8] = {0};
    for (uint32_t i = 0; i < p.nstage; i++) prog_key(&p, i, md[i]);
    said("by keys %d", vka_shaders_by_keys(md, p.nstage, sh));
    if (one_in(3)) gpb_prog_release(&p);
}
static void opened(void) {
    int has_int64 = (int)below(2);
#ifdef NEW
    vka_shader_open(has_int64);
#else
    vka_shader_addr64_hook(has_int64); vka_shader_pfb_hook(); vka_shader_relay_init();
#endif
    said("library %016llx differs %u, %d compute shaders", (unsigned long long)vka_shader_lib_id(), vka_shader_lib_differs(), vka_shader_lib_stage_keys(DMSH_VK_STAGE_CS, NULL, 0));
}
static void has(uint64_t key) {
    said("has %016llx: %d, form %d", (unsigned long long)key, vka_shader_lib_has(key), vka_shader_memu_key(key));
}
// Where the library comes from: the pack folder, DM_VK_SHLIB, DM_VK_SHLIB_MODS, the device's storage buffer alignment
#define EIGHT "1.lib:1.lib:1.lib:1.lib:1.lib:1.lib:1.lib:1.lib"
static const struct { const char *pack, *file, *mods; uint32_t align; } scenes[] = {
    {"packs/own", NULL, NULL, 64}, {"packs/own", "", "", 16}, {"packs/own", NULL, "no.lib::other.lib:aligned.lib:1.lib", 32}, {"packs/own", NULL, EIGHT ":0.lib:0.lib", 64},
    {"packs/own", NULL, "1.lib", 48}, {"packs/same", NULL, "1.lib", 64}, {"packs/compatible", NULL, "1.lib", 64}, {"packs/both", NULL, NULL, 64}, {"packs/unnamed", NULL, "1.lib", 64},
    {"packs/unknown", NULL, NULL, 64}, {"packs/cut", NULL, NULL, 64}, {"packs/empty", NULL, "1.lib", 64}, {"packs/none", NULL, NULL, 64}, {"", NULL, NULL, 64}, {NULL, NULL, NULL, 64},
    {"packs/own", "no.lib", NULL, 64}, {"packs/own", "other.lib", "1.lib", 64}, {"packs/own", "packs/both/shaders/v-a/dmsh_vk.lib", NULL, 64},
};
static void play_pack(uint32_t at) {
    rng = at * 0x9E3779B97F4A7C15 + 1;
    sum = 0xcbf29ce484222325;
    device(at); switches();
    uint32_t scene = at % (sizeof scenes / sizeof scenes[0]);
    pack = scenes[scene].pack; str_lib = scenes[scene].file; str_mods = scenes[scene].mods; V.sb_align = scenes[scene].align;
    if (!one_in(8)) cfg.shader.tex_dyn = -1;
    said("path before %s", vka_shader_lib_path());
    opened();
    if (vka_shader_lib_id()) said("path %s", vka_shader_lib_path());
    for (int i = 0; i < 150; i++) {
        uint64_t key = one_in(9) ? any_key() : key_of(&reads);
        has(key);
        vka_shader *s = vka_shader_by_key(key);
        if (s) state(s);
        if (i == 70) vka_shader_lib_advise_drop();
    }
    said("handles %u %u", vka_shader_dyn_count(1), vka_shader_dyn_count(0));
}
static void play(uint32_t at) {   // (dropping the modules of all shaders at once and the list of those made are the caches' and the preparing step's: c_pipeline)
    rng = at * 0x9E3779B97F4A7C15 + 1;
    sum = 0xcbf29ce484222325;
    device(at); switches(); opened();
    vka_shader *made[96];
    int n = 0;
    for (int i = 0; i < 96; i++) {
        uint64_t key = one_in(40) ? rnd() : any_key();
        has(key);
        vka_shader *s = vka_shader_by_key(key);
        if (!s) continue;
        state(s);
        made[n++] = s;
        asked(s);
        if (i % 24 == 23) {
            vka_shader *held = made[below((uint32_t)n)];
            vka_shader_pp_allow_drop(one_in(2));
            vka_shader_pp_pin(held); vka_shader_pp_pin(held); vka_shader_pp_unpin(held);
            vka_shader_pp_unpin(held);
        }
        if (i % 4 == 0) programs((uint32_t)i);
    }
    unsigned floats, refused;
    vka_shader_imgfloat_counts(&floats, &refused);
    said("counts %u %u, formats %u, handles %u %u, scale %u %u %u", floats, refused, vka_shader_imgdecl_count(), vka_shader_dyn_count(1), vka_shader_dyn_count(0), vka_rs_sh[0], vka_rs_sh[1], vka_rs_sh[2]);
}

#ifndef PIPELINES
#ifdef NEW
// What no configuration asks for (generate.py --more): every shader of the library through the device's compiler (DM_VK_SHLIB_CHECK), and the stages the library lacks
// saved to a folder (DM_NVN_SHDUMP): a control section of each console, the second's code out of reach
static void more(void) {
    static uint32_t control[2][0x880 / 4], code[2][16];
    rng = 1;
    device(3); switches();
    cfg = pn_engine_config_default();
    cfg.shader.shlib_check = has_cfg = 1;
    str_saved = "saved";
    opened();
    for (uint32_t k = 0; k < 2; k++) {
        for (uint32_t i = 0; i < 0x880 / 4; i++) control[k][i] = 0x01010101 * (i + k & 0xff);
        for (uint32_t i = 0; i < 16; i++) code[k][i] = i + k;
        if (k) { control[k][0] = 0x98761234; control[k][1] = 0xc9; control[k][0x44 / 4] = sizeof code[k]; }
        else { control[k][0x20 / 4] = 0x800; control[k][0x704 / 4] = sizeof code[k]; }
        prog_t p = {.magic = PROG_MAGIC, .nstage = 1, .serial = 1 + k};
        p.sd[0].data = (uint64_t)(uintptr_t)code[k]; p.sd[0].control = control[k];
        readable = k ? 0 : p.sd[0].data;
        vka_progsh ps;
        int ok = vka_prog_shaders(&p, &ps);
        said("saved %d %#x %016llx", ok, ps.bad, (unsigned long long)p.sd[0].data);
    }
}
#endif
// inputs LIBRARY MOD_LIBRARY HANDLES FIRST LAST: a line per configuration, or with TRACE its events
int main(int argc, char **argv) {
    char err[256];
    if (argc != 6 || !vka_shlib_open(&game, argv[1], NULL, NULL, NULL, NULL, err, sizeof err)
        || !vka_shlib_open(&mods, argv[2], NULL, NULL, NULL, NULL, err, sizeof err) || !vka_shlib_open(&reads, argv[3], NULL, NULL, NULL, NULL, err, sizeof err)) { fprintf(stderr, "no library: %s\n", argc == 6 ? err : ""); return 2; }
    str_lib = argv[1];
    snprintf(g_profile.id, sizeof g_profile.id, "%s", "HARNESS");
    trace = getenv("TRACE") != NULL;
    for (uint32_t at = (uint32_t)atoi(argv[4]); at < (uint32_t)atoi(argv[5]); at++) {
        fflush(stdout);
        pid_t child = fork();
        if (!child) {
            str_mods = at % 3 ? argv[2] : NULL;
#ifdef NEW
            if (getenv("MORE")) { more(); fflush(stdout); _exit(0); }
#endif
            if (at < 210) play(at);
            else play_pack(at);
            printf("%u %lu %016llx\n", at, events, (unsigned long long)sum);
            fflush(stdout);
            _exit(0);
        }
        int end;
        waitpid(child, &end, 0);
        if (end) { printf("%u died of %#x\n", at, end); }
    }
    return 0;
}
#endif
