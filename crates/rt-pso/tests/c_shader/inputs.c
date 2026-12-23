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

#ifdef NEW   // what only rt-vk-backend's pipelines ask for now (pipeline/describe.rs), asked as they do
static uint32_t vka_shader_sg_pin(int stage) { return pn_module_subgroup_pin(stage); }
static int vka_shader_centroid_loc(uint64_t key) { return pn_module_centroid(key); }
static VkShaderModule vka_shader_gs_module(vka_shader *s) { return s->gs_fx > 0 ? kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_CLAIMED, .claim = true}) : VK_NULL_HANDLE; }
static VkShaderModule vka_shader_spec_module(vka_shader *s, int gl) { return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_FOLDED, .gl = gl != 0}); }
static VkShaderModule vka_shader_vin_module(vka_shader *s, uint32_t u, uint32_t i) { return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_INPUTS, .u = u, .s = i}); }
static VkShaderModule vka_shader_cs_module(vka_shader *s) {
    PnModuleShader sh = words_of(s);
    return (VkShaderModule)pn_vkb_module_compute(&sh, s->modules);
}
static VkShaderModule vka_shader_img_module(vka_shader *s, uint64_t u, uint64_t i, uint64_t f, uint64_t h4, uint64_t h2) {
    return kept_module(s, (PnModuleRecipe){.kind = PN_MODULE_IMAGES, .u = u, .s = i, .f = f, .h4 = h4, .h2 = h2});
}
static VkShaderModule vka_shader_gs_link_module(vka_shader *gs, vka_shader *vs, vka_shader *fs, int claim) {
    if (!gs || !vs || !fs) return VK_NULL_HANDLE;
    PnModuleShader g = words_of(gs), v = words_of(vs), f = words_of(fs);
    PnModuleRecipe r = {.kind = PN_MODULE_LINKED, .claim = claim != 0, .vs = vs->key, .fs = fs->key};
    return (VkShaderModule)pn_vkb_module(&g, gs->modules, &r, &v, &f);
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
    V.subgroup_quad = below(2);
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
    vka_rs_q = one_in(4) ? 6 : VKRS_ONE;
}
static int switched(void) { return (int)below(3) - 1; }   // -1 the default, 0 off, 1 on
static void switches(void) {
    defaults.subgroup_pin = below(2); defaults.subgroup_gs = below(2); defaults.shuffle_lds = below(2); defaults.one_lane_profile = below(2);
    defaults.gs_fill = below(2); defaults.quad_shfl = below(2); defaults.guarded_log2 = below(2); defaults.img_decl = below(2);
    has_cfg = !one_in(5);
    cfg = pn_engine_config_default();
    struct PnShaderConfig *s = &cfg.shader;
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
static void asked(vka_shader *s, vka_shader *const made[], int n) {
    int stage = s->e->stage;
    for (int v = -1; v <= VKA_MOD_CENTROID_INPUT + 1; v++) if (v == 0 || !one_in(3)) shown("variant", vka_shader_module(s, v));
    said("dual %d, centroid %d, range %d", vka_shader_has_dual(s), vka_shader_centroid_loc(s->key), vka_shader_tex_range(s));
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
            shown("compute", vka_shader_cs_module(s));
            uint64_t u = some(0x3ff), t = some(0x3ff) & ~u, f = some(0x3ff) & ~u & ~t;
            shown("images", vka_shader_img_module(s, u, t, f, f & some(0x3ff), f & some(0x3ff)));
        }
        if (stage == DMSH_VK_STAGE_GS) {
            shown("claimed", vka_shader_gs_module(s));
            shown("linked", vka_shader_gs_link_module(s, made[below((uint32_t)n)], made[below((uint32_t)n)], one_in(2)));
        }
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
static void play(uint32_t at) {
    rng = at * 0x9E3779B97F4A7C15 + 1;
    sum = 0xcbf29ce484222325;
    device(at); switches(); opened();
    for (int i = 0; i < 9; i++) said("pin %d: %u", i, vka_shader_sg_pin(i));
    vka_shader *made[96];
    int n = 0;
    for (int i = 0; i < 96; i++) {
        uint64_t key = one_in(40) ? rnd() : any_key();
        has(key);
        vka_shader *s = vka_shader_by_key(key);
        if (!s) continue;
        state(s);
        made[n++] = s;
        asked(s, made, n);
        if (i % 24 == 23) {
            vka_shader *held = made[below((uint32_t)n)];
            vka_shader_pp_allow_drop(one_in(2));
            vka_shader_pp_pin(held); vka_shader_pp_pin(held); vka_shader_pp_unpin(held);
            said("dropped %zu", vka_shader_drop_modules());
            vka_shader_pp_unpin(held);
        }
        if (i % 4 == 0) programs((uint32_t)i);
    }
    size_t kept = 0;
    PnStampEntry *all = vka_shader_made(&kept);
    said("made %zu", kept);
    for (size_t i = 0; i < kept; i++) said("%016llx %016llx", (unsigned long long)all[i].key, (unsigned long long)all[i].hash);
    unsigned floats, refused;
    vka_shader_imgfloat_counts(&floats, &refused);
    said("counts %u %u, formats %u, handles %u %u, scale %u %u %u", floats, refused, vka_shader_imgdecl_count(), vka_shader_dyn_count(1), vka_shader_dyn_count(0), vka_rs_sh[0], vka_rs_sh[1], vka_rs_sh[2]);
}

#ifndef PIPELINES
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
