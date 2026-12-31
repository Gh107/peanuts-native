// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The devices, switches and draws the harness makes pipelines for (generate.py). Every configuration runs in processes of its own, again over the
// files the run before left: the first ones twice, the next ones three times, shorter, with the files or the shader library changed in between,
// and the last ones with the pipelines of the lists made ahead and what the runs before used (Smoother next start), some of it damaged or of
// another driver. The ones after those link their pipelines from parts (VK_EXT_graphics_pipeline_library), some on the asynchronous threads, over a driver that ends
// the process on some shaders, so that the runs after leave those out; the next ones draw the same shaders again with one thing of the state changed, and in the last ones compiles take time and
// the driver ends the process on a shader only once. The last ones are lists made ahead again, beside the warm-up of the library's compute shaders, with little memory, compiles
// that take time and records of mesh draws that went through compute. The threads run one after another where the replay waits (stubs.c): what they do at once has
// no one order to compare. From 690 on the preparing step runs before the game, over lists of the profile's programs, and the game sets programs of its own whose parts are
// made in the background: their caches are written in shards, merged or opened a few at a time, damaged, of another library, and given up while nothing asks for them.
static int keep_pct = 50;
static uint64_t by_stage[8][1024];
static uint32_t nstage[8];
#define LISTED(at) (((at) >= 210 && (at) < 330) || ((at) >= 570 && (at) < 690))   // with lists made ahead
#define PREPARED(at) ((at) >= 690)   // with shader parts made ahead
static uint64_t of_stage(int stage) { return nstage[stage] ? by_stage[stage][below(nstage[stage])] : 0; }

static void pipeline_device(uint32_t at) {
    V.push_desc = !one_in(4); V.max_push = one_in(3) ? 8 : 32; V.vin_dyn = !one_in(3); V.fb_loop = below(2); V.depth_clamp = below(2); V.cache_ctl = below(2);
    V.divisor = 1; V.max_vin_bindings = ~0u;   // (the old C made listed pipelines whatever divisors and bindings they have)
    V.props.vendorID = 0x5143; V.props.deviceID = 0x43051401; V.props.driverVersion = 512 << 22 | 744 << 12;
    memset(V.props.pipelineCacheUUID, 0x5a, 16);
    vk.vkCreateDescriptorSetLayout = make_set_layout; vk.vkCreatePipelineLayout = make_layout; vk.vkDestroyPipelineLayout = drop_layout;
    vk.vkCreatePipelineCache = make_cache; vk.vkDestroyPipelineCache = drop_cache; vk.vkGetPipelineCacheData = cache_data; vk.vkMergePipelineCaches = merge_caches;
    vk.vkCreateGraphicsPipelines = make_graphics; vk.vkCreateComputePipelines = make_compute; vk.vkDestroyPipeline = drop_pipeline;
    vk.vkGetPhysicalDeviceFormatProperties = format_properties; vk.vkGetPhysicalDeviceProperties2 = device_properties; vk.vkGetDeviceProcAddr = device_function;
    classic = one_in(4);
    defaults.push_desc_force_off = one_in(4); defaults.push_desc_profile_off = one_in(4); defaults.depth_only_blend = below(2); defaults.terrain_normal_centroid = below(2);
    defaults.prewarm_threads = 0; defaults.cs_warm = 0;
    has_live = !one_in(4); has_cfg = 1;
    if (has_live) atomic_store(&live.push_desc, switched());
    atomic_store(&live.skip_ndve, below(2));
    cfg.pso.prewarm = 0; cfg.pso.cs_warm = 0; cfg.pso.pso_async = 0; cfg.pso.pso_prep = 0; cfg.pso.cs_lane = 0;
    cfg.pso.depth_only_blend = switched(); cfg.pso.pcache_disabled = one_in(10); cfg.pso.prewarm_why = (int)below(2) * 64;
#ifdef NEW
    cfg.pso.pso_careful = true;   // (linking() has it off where the driver ends the process: the old C skipped the draws of a pipeline that is left out)
    cfg.pso.prewarm_wait_s = 0;   // (the old C did not wait for a list that does not say what was used)
    pn_vkb_prewarm_v2_set(false);   // (the old C had no Prewarm 2.0 dedup, checkpoints, or scratch caches)
    pn_prewarm_both_forms_set(false);   // (the old C's list had the records of this driver's form of vertex input alone)
#endif
    guest_fp = one_in(12); str_tag = at % 3 ? NULL : "turnip";
}
#ifdef NEW
#define vka_pso_watch pn_vkb_ahead_watch   // (the quick menu asks Rust itself)
#define vka_pso_watch_learn(on) pn_prewarm_learn((on) != 0)
#define MAY_SKIP , true   // (the old C skipped every dispatch whose pipeline was not made yet)
#else
#define MAY_SKIP
#endif
static int shaders_of_a_draw(vka_shader *sh[VKA_NSTAGE]) {
    static const int nvn[8] = {0, 3, 4, 2, 1, 5, 6, 7};   // by DMSH_VK_STAGE_*
    memset(sh, 0, VKA_NSTAGE * sizeof *sh);
    int mesh = V.mesh && one_in(4), stages[4] = {mesh ? DMSH_VK_STAGE_MS : DMSH_VK_STAGE_VS, one_in(8) ? -1 : DMSH_VK_STAGE_FS, -1, -1};
    if (mesh) stages[2] = one_in(2) ? DMSH_VK_STAGE_TS : -1;
    else if (one_in(4)) stages[2] = DMSH_VK_STAGE_GS;
    else if (one_in(5)) { stages[2] = DMSH_VK_STAGE_TCS; stages[3] = DMSH_VK_STAGE_TES; }
    for (int i = 0; i < 4; i++) {
        if (stages[i] < 0) continue;
        vka_shader *s = NULL;
        for (int t = 0; t < 12 && !s; t++) s = vka_shader_by_key(of_stage(stages[i]));
        if (!s) return i > 1;
        sh[nvn[stages[i]]] = s;
    }
    return 1;
}
static void state_of_a_draw(vka_shader *const sh[VKA_NSTAGE], vka_gkey *k) {
    static const uint32_t formats[] = {37, 44, 97, 98, 76, 41, 122, 95, 13, 20, 109, 0}, depths[] = {0, 126, 129, 130, 124};
    memset(k, 0, sizeof *k);
    k->ncolor = below(9);
    int masked = one_in(4);
    for (int i = 0; i < k->ncolor; i++) {
        k->cfmt[i] = formats[below(12)];
        k->att[i].en = below(2); k->att[i].src = below(19); k->att[i].dst = below(19); k->att[i].op = below(5); k->att[i].srca = below(19); k->att[i].dsta = below(19); k->att[i].opa = below(5);
        k->att[i].mask = masked ? 0 : below(16);
    }
    k->dfmt = depths[below(5)]; k->sfmt = k->dfmt > 126 ? k->dfmt : 0;
    k->samples = 1u << below(3); k->topo = below(11); k->poly_mode = one_in(5) ? below(3) : 0; k->depth_clamp = below(2); k->a2c = one_in(4);
    k->logic_en = one_in(8); k->logic_op = below(16); k->gl_depth = below(2);
    k->fs_variant = one_in(3) ? below(5) : 0; k->alpha_func = one_in(3) ? below(9) : 0;
    k->gs_fx = sh[2] && sh[2]->gs_fx > 0 && below(2);
    if (one_in(5)) { k->vin_u = some(7); k->vin_s = some(15) & ~k->vin_u; }
    if (sh[3] || sh[4]) k->patch_cp = below(5);
    if (one_in(5)) for (int i = 0; i < 5; i++) { k->tex_u[i] = some(7); k->tex_s[i] = some(15) & ~k->tex_u[i]; }
    k->vin_static = !V.vin_dyn;
    if (k->vin_static) {
        for (int i = 0; i < 32; i++) if (one_in(6)) { k->va[i].used = 1; k->va[i].fmt = formats[below(11)]; k->va[i].offset = 4 * below(32); k->va[i].binding = below(33); }
        for (int i = 0; i < 33; i++) if (one_in(6)) { k->vb[i].used = 1; k->vb[i].stride = 4 * below(64); k->vb[i].divisor = below(4); }
    }
}
// The same shaders with one thing of the state changed: what of it a pipeline and each of its parts is told apart by
static void changed_by_one(vka_shader *const sh[VKA_NSTAGE], vka_gkey *k) {
    vka_gkey other;
    state_of_a_draw(sh, &other);
    int n = k->ncolor;
    switch (below(20)) {
    case 0: case 1: case 2: k->patch_cp = other.patch_cp; break;   // (0 without tessellation)
    case 3: k->samples = other.samples; break;
    case 4: k->a2c = !k->a2c; break;
    case 5: k->depth_clamp = !k->depth_clamp; break;
    case 6: k->poly_mode = below(3); break;
    case 7: k->topo = other.topo; break;
    case 8: k->gl_depth = !k->gl_depth; break;
    case 9: k->fs_variant = other.fs_variant; break;
    case 10: k->alpha_func = below(9); break;
    case 11: memcpy(k->cfmt, other.cfmt, (size_t)n * sizeof *k->cfmt); break;
    case 12: k->dfmt = other.dfmt; k->sfmt = other.sfmt; break;
    case 13: k->logic_en = !k->logic_en; break;
    case 14: k->logic_op = other.logic_op; break;
    case 15: for (int i = 0; i < n; i++) k->att[i].mask = k->att[i].mask ? 0 : 15; break;   // drawn for its depth alone, or not any more
    case 16: k->vin_u = other.vin_u; k->vin_s = other.vin_s; break;
    case 17: memcpy(k->tex_u, other.tex_u, sizeof k->tex_u); memcpy(k->tex_s, other.tex_s, sizeof k->tex_s); break;
    case 18: memcpy(k->va, other.va, sizeof k->va); memcpy(k->vb, other.vb, sizeof k->vb); break;   // (zero with dynamic vertex input)
    default: if (n) k->att[below((uint32_t)n)] = other.ncolor ? other.att[0] : k->att[0]; break;
    }
}
static void said_layout(const char *what, int ok, const vka_layout *l) {
    said("%s %d: %llu, set %llu, push %d, %u descriptors", what, ok, (unsigned long long)(uintptr_t)l->layout, (unsigned long long)(uintptr_t)l->set0, l->push, l->ndesc);
}
#define SHARD(n) "vk_pipelines-fp0.bin.parts.s000" #n ".bin"
static int by_bytes(const void *a, const void *b) { return memcmp(a, b, 24); }
static void said_files(const char *dir) {
    static const char *const names[] = {"own.bin", "own.bin.lib", "own.bin.keys", "vk_pipelines.bin", "vk_pipelines.bin.lib", "vk_pipelines-fp0.bin.tmp", "vk_pipelines-fp0.bin.lib.tmp", "vk_pipelines-fp0.bin", "vk_pipelines-fp0.bin.lib", "vk_pipelines-turnip-fp0.bin", "vk_pipelines-turnip-fp0.bin.lib", "vk_pipelines.keys", "vk_pipelines.keys.system.hot", "vk_pipelines.keys.system.tf",
        "vk_pipelines.keys.turnip.hot", "vk_pipelines.keys.turnip.tf", "vk_pipelines-fp0.bin.parts", "vk_pipelines-fp0.bin.parts.done", "vk_pipelines-fp0.bin.parts.delta",
        "vk_pipelines.keys.programs2", "vk_pipelines-fp0.bin.heavy", "vk_pipelines-fp0.bin.skip", "vk_pipelines-fp0.bin.parts.sidx", "vk_pipelines-fp0.bin.parts.inflight", "vk_pipelines-fp0.bin.parts.skip",
        SHARD(0), SHARD(1), SHARD(2), SHARD(3), SHARD(4), SHARD(5), SHARD(6), SHARD(7), SHARD(8), SHARD(9)};
    for (size_t i = 0; i < sizeof names / sizeof *names; i++) {
        char path[256];
        snprintf(path, sizeof path, "%s/%s", dir, names[i]);
        FILE *f = fopen(path, "rb");
        if (!f) continue;
        static uint8_t all[1 << 22];
        size_t n = fread(all, 1, sizeof all, f);
        fclose(f);
        if (strstr(names[i], ".sidx") && n > 12 && n < 16) memset(all + 12, 0, n - 12);   // (what is left of its count)
#ifdef NEW
        if (strstr(names[i], ".sidx") && n > 16) {   // (which shards were looked through is new)
            size_t left = 16;
            for (size_t at = 16; at < n; at += 24) if (all[at] != 0xff) { memmove(all + left, all + at, 24); left += 24; }
            uint32_t count = (uint32_t)((left - 16) / 24);
            memcpy(all + 12, &count, 4);
            n = left;
            if (!count) continue;
        }
#endif
        if (strstr(names[i], ".sidx") && n > 16) qsort(all + 16, (n - 16) / 24, 24, by_bytes);   // (a hash table's order)
#ifndef NEW
        // The one wanted difference: a pipeline suspected once, whose parts the driver refused and which was then made whole, stayed a suspect with the old C.
        // Sets 513 and 760 have one (another library makes them other sets): from their second and third run on the list is to be empty
        if (((at_ == 513 && run_) || (at_ == 760 && run_ > 1)) && strstr(names[i], ".skip")) { if (n != 80) abort(); n = 16; }
#endif
        size_t from = strstr(names[i], ".skip") ? 16 : 0;   // (after its stamp, which names the build)
        said("file %s: %zu bytes %016llx", names[i], n, (unsigned long long)of(all + from, n > from ? n - from : 0));
    }
}
// What another run finds: the files as they are or damaged, and the same shader library, another version of it or a mod's
static char own[80];
static void changed_since(uint32_t at, int run, const char *dir) {
    rng = (at * 8 + (uint32_t)run) * 0x9E3779B97F4A7C15 + 7;
    static const char *const libs[] = {"0.lib", "0.lib", "carried.lib", "half.lib", "1.lib"};
    static const int keeps[] = {50, 50, 0, 10, 200};
    str_lib = libs[below(5)];
    keep_pct = keeps[below(5)];
    cache_grows = one_in(4) ? (int)below(5) : 0; cache_refuses = one_in(8) ? 1 + (int)below(2) : 0;
    snprintf(own, sizeof own, "%s/own.bin", dir);
    str_cache = at % 5 == 0 ? own : at % 11 == 0 ? "0" : NULL;
    char file[128], stamp[136];
    snprintf(file, sizeof file, "%s/%s", dir, at % 5 == 0 ? "own.bin" : at % 3 ? "vk_pipelines-fp0.bin" : "vk_pipelines-turnip-fp0.bin");
    snprintf(stamp, sizeof stamp, "%s.lib", file);
    switch (run ? below(10) : 9) {
    case 0: truncate(file, 40); break;
    case 1: truncate(file, 20); break;
    case 2: { FILE *f = fopen(file, "r+b"); if (f) { fseek(f, 9, SEEK_SET); fputc(0x77, f); fclose(f); } break; }
    case 3: unlink(stamp); break;
    case 4: truncate(stamp, 17); break;   // an older host's: the library alone
    case 5: { FILE *f = fopen(stamp, "wb"); if (f) { fputs("no stamp\n", f); fclose(f); } break; }
    case 6: chmod(dir, 0500); break;
    case 7: snprintf(file, sizeof file, "%s/vk_pipelines%s.bin", dir, at % 3 ? "" : "-turnip"); { FILE *f = fopen(file, "wb"); if (f) { fputs("an older generation", f); fclose(f); } } break;
    default: break;
    }
}
// What a run makes ahead and what it learns
static struct { int threads, learning, mesh_first, other_input, seeded; uint32_t keep; } plan;
static void damaged(const char *file) {
    uint8_t all[4096];
    FILE *f = fopen(file, "r+b");
    if (!f) return;
    size_t n = fread(all, 1, sizeof all, f);
    fseek(f, 0, SEEK_END);
    long size = ftell(f);
    switch (below(7)) {
    case 0: fclose(f); truncate(file, size - (long)below(60)); return;
    case 1: fclose(f); truncate(file, below(30)); return;
    case 2: if (n > 20) { fseek(f, 16, SEEK_SET); fputc(all[16] ^ 1, f); } break;   // another layout
    case 3: fputs("BAD", f); fseek(f, 0, SEEK_SET); fputs("NO", f); break;
    case 4: if (n > 24 + 90) { fseek(f, 24 + 48 + 40, SEEK_SET); fputc(200, f); } break;   // a first record of 200 colours
    case 5: if (n > 25) { fseek(f, 24, SEEK_SET); fputc(3, f); } break;   // of an unknown kind
    default: if (n > 13) { fseek(f, 12, SEEK_SET); fputc(all[12] + 1, f); } break;   // a record more than there are
    }
    fclose(f);
}
static void through_compute(const char *file) {   // some records become ones of mesh draws through compute: a vertex form's or a compute form's key
    FILE *f = fopen(file, "r+b");
    if (!f) return;
    struct { uint8_t kind, bad; uint16_t pad; uint32_t len; uint64_t shaders[5]; } r;
    _Static_assert(sizeof r == 48, "a record's head");
    for (long at = 24; !fseek(f, at, SEEK_SET) && fread(&r, sizeof r, 1, f) == 1 && r.len <= 992; at += (long)(sizeof r + r.len)) {
        uint64_t mesh = of_stage(DMSH_VK_STAGE_MS);
        if (r.kind == 2 || !mesh || !one_in(4)) continue;
        r.shaders[0] = mesh ^ (r.kind ? VKA_MEMU_KEY_CS : VKA_MEMU_KEY_VS);
        fseek(f, at, SEEK_SET); fwrite(&r, sizeof r, 1, f);
    }
    fclose(f);
}
static void planned(uint32_t at, int run, const char *dir) {
    rng = (at * 8 + (uint32_t)run) * 0x9E3779B97F4A7C15 + 7;
    static const char *const names[] = {"vk_pipelines.keys", "vk_pipelines.keys.system.hot", "vk_pipelines.keys.system.tf", "vk_pipelines.keys.turnip.hot"};
    char file[128];
    cache_grows = cache_refuses = 0; str_cache = NULL; keep_pct = 50; str_lib = run && one_in(6) ? "half.lib" : "0.lib";
    plan.threads = (int)below(4); plan.learning = !one_in(4); plan.other_input = run && one_in(8); plan.keep = one_in(4) ? 1 + below(8) : 16384; plan.mesh_first = below(2);
    static const char *const digits[] = {"0", "1", "2", "3"};
    str_prewarm = digits[plan.threads];
    if (run == 2 && one_in(3)) { str_prewarm = NULL; plan.threads = -1; }   // this driver's default: only what the runs before used
    plan.seeded = run && one_in(3);
    dm_vk_prewarm_seed = NULL; dm_vk_prewarm_seed_len = 0;
    if (plan.seeded) {   // the last run's list comes with the profile
        snprintf(file, sizeof file, "%s/%s", dir, names[0]);
        FILE *f = fopen(file, "rb");
        static uint8_t seed[1 << 20];
        if (f) { dm_vk_prewarm_seed_len = fread(seed, 1, sizeof seed, f); dm_vk_prewarm_seed = seed; fclose(f); }
        if (one_in(5) && dm_vk_prewarm_seed_len > 17) seed[16] ^= 1;
        if (one_in(2)) unlink(file);
        else if (dm_vk_prewarm_seed_len > 200) truncate(file, (long)(dm_vk_prewarm_seed_len / 2));
    }
    if (run && one_in(3)) { snprintf(file, sizeof file, "%s/%s", dir, names[below(4)]); damaged(file); }
    if (at >= 570 && run && one_in(2)) { snprintf(file, sizeof file, "%s/%s", dir, names[0]); through_compute(file); }
    if (run && one_in(6)) chmod(dir, 0500);
}
// The compute warm-up beside the lists, and little memory
static void warming(uint32_t at) {
    static const uint32_t mb[] = {8192, 5000, 5000, 4000, 1500, 0}, stops[] = {0, 100, 1000};
    timed = yields = 1; tick = 0;
    cfg.pso.cs_warm = one_in(4) ? -1 : (int)below(4) != 0; defaults.cs_warm = below(2);
    cfg.pso.cs_warm_max = one_in(5) ? (int)below(4) : 256; cfg.pso.cs_warm_stop_ms = stops[below(3)];
    avail_mb = mb[below(6)]; total_mb = one_in(3) ? 5000 : 16384;
    cfg.pso.pso_async = at % 4 == 0; live.pso_slots = switched() * 2;
}
static vka_shader *capturing(vka_shader *s) {   // a vertex shader's capture variant for a layout of its own
    vka_tf_layout l = {0};
    l.stride[0] = 16; l.n[0] = 1; l.loc[0][0] = 0; l.comp[0][0] = 4;
    vka_shader *v = s ? vka_tf_learned(s, &l) : NULL;
    return v ? v : s;
}
// Pipelines linked from parts
static void linking(uint32_t at) {
    str_tag = NULL; V.gpl = V.cache_ctl = 1; V.xfb = 0; classic = one_in(4); guest_fp = 0; tick = 0;   // (no time passes: how often the clock is read is no event)
    cfg.pso.pcache_disabled = false; cfg.pso.pso_async = (int)below(3); cfg.pso.cs_lane = (int)below(3); cfg.pso.pso_link_now = !one_in(4); cfg.pso.pso_prep_guard = !one_in(6) || careful;
    str_prewarm = at % 3 ? "0" : "1"; cfg.pso.prewarm = at % 3 ? 0 : 1; cfg.pso.prewarm_seed = true;
    has_live = 1;
    live.gpl_opt = !one_in(5); live.gpl_probe = below(2); live.gpl_giveup = (int)below(5); live.pso_slots = switched() * 2; live.cs_async = !one_in(4); live.cs_async_retype = below(2);
    live.pso_prefetch_mode = 0; live.prewarm_keep = 16384;
    deadly = at % 4 == 1 || careful; refuses_pre = at % 5 == 2 ? 1 + (int)below(2) : 0;
    if (at >= 510) { timed = 1; deadly = at % 2 ? 2 : 0; }
#ifdef NEW
    live.pso_order = false;   // (as the old C did)
    cfg.pso.pso_careful = careful || !deadly;   // (where the driver ends no process the switch is on and changes nothing)
#endif
    pn_compile_lock_install(below(2), (void **)&vk.vkCreateGraphicsPipelines, (void **)&vk.vkCreateComputePipelines, (void **)&vk.vkCreatePipelineCache, (void **)&vk.vkGetPipelineCacheData,
                            (void **)&vk.vkMergePipelineCaches);
}
// Shader parts made ahead: the programs of a set, some of them of no use, and what of them its lists hold
static struct { uint8_t md[6][8]; unsigned n; } progs[96];
static int nprogs;
static uint8_t *record(uint8_t *r, int i) {   // 144 bytes: 64 of the stages and the state, then the retyped textures
    memset(r, 0, 144);
    memcpy(r, progs[i].md, 48);
    if (layers >= 0) { r[48] = (uint8_t)progs[i].n; r[52] = 1; return r; }   // (the draws have this state)
    r[48] = (uint8_t)(one_in(40) ? 7 : progs[i].n);
    if (one_in(4)) { r[49] = (uint8_t)below(5); r[50] = (uint8_t)below(9); r[51] = (uint8_t)one_in(4); r[53] = (uint8_t)below(2); r[54] = (uint8_t)(one_in(4) ? below(3) : 0); }
    r[52] = (uint8_t)(1u << below(3));
    if (one_in(6)) { uint32_t u = some(7); memcpy(r + 56, &u, 4); }
    if (one_in(6)) { uint64_t u = some(7); memcpy(r + 64, &u, 8); }
    return r;
}
static void lists(uint32_t at, int run, const char *dir) {
    static char files[3][96];
    rng = at * 0x9E3779B97F4A7C15 + 11;
    nprogs = 8 + (int)below(80);
    for (int i = 0; i < nprogs; i++) {
        int stages[] = {DMSH_VK_STAGE_VS, DMSH_VK_STAGE_FS, one_in(6) ? DMSH_VK_STAGE_GS : -1, one_in(12) ? DMSH_VK_STAGE_CS : -1};
        progs[i].n = 0;
        memset(progs[i].md, 0, sizeof progs[i].md);
        for (int s = 0; s < 4; s++) {
            if (stages[s] < 0) continue;
            uint64_t key = one_in(40) ? 5 : by_stage[stages[s]][below(nstage[stages[s]] < 24 ? nstage[stages[s]] : 24)];
            for (int b = 0; b < 8; b++) progs[i].md[progs[i].n][b] = (uint8_t)(key >> (56 - 8 * b));
            progs[i].n++;
        }
    }
    int older = one_in(4), changes = one_in(4) && !hanging && !unknown && layers < 0 ? 2 : 99;   // the lists of an older launcher; another version of them from the third run on
    for (int which = 0; which < 3; which++) {
        int most = one_in(3) ? 0 : (int)below((uint32_t)nprogs) + (run >= changes);
        snprintf(files[which], sizeof files[which], "%s/list-%d", dir, which);
        str_lists[which] = most ? files[which] : NULL;
        FILE *f = fopen(files[which], "wb");
        if (!f) continue;
        static const uint64_t head[2] = {0x3350524750544e50ull, 144};
        if (which == 1 && !older) fwrite(head, sizeof head, 1, f);
        for (int i = 0; i < most; i++) {
            uint8_t r[144];
            int p = (int)below((uint32_t)nprogs);
            if (which) fwrite(record(r, p), which == 1 && !older ? 144 : 64, 1, f);
            else { fwrite(progs[p].md[0], 8, 1, f); fwrite(progs[p].md[1], 8, 1, f); }
        }
        fclose(f);
    }
}
static void between(uint32_t at, int run, const char *dir) {   // what the next run finds of the parts' caches
    rng = (at * 8 + (uint32_t)run) * 0x9E3779B97F4A7C15 + 13;
    if (hanging || unknown || layers >= 0) { str_lib = unkept && run == 2 ? "carried.lib" : "0.lib"; cache_grows = cache_refuses = 0; return; }
    static const char *const libs[] = {"0.lib", "0.lib", "0.lib", "0.lib", "carried.lib", "half.lib"};
    static const char *const ends[] = {"", ".s0000.bin", ".s0001.bin", ".s0002.bin", ".delta", ".done", ".sidx"};
    str_lib = libs[run ? below(6) : 0];
    cache_grows = one_in(6) ? (int)below(5) : 0; cache_refuses = one_in(12) ? 1 + (int)below(3) : 0;
    char file[128], other[128];
    snprintf(file, sizeof file, "%s/vk_pipelines-fp0.bin.parts%s", dir, ends[below(7)]);
    // An index that names shards that are gone is dropped now: here the files stay whole
    static const uint32_t whole[] = {703, 715, 747, 750, 757, 772, 787, 807, 825};
    for (int i = 0; i < 9; i++) if (at == whole[i]) return;
    switch (run ? below(12) : 11) {
    case 0: truncate(file, strstr(file, ".sidx") ? 14 : 40); break;   // (which entry is an index's first is a hash table's)
    case 1: truncate(file, strstr(file, ".sidx") ? 8 : 21); break;
    case 2: { FILE *f = fopen(file, "r+b"); if (f) { fseek(f, 9, SEEK_SET); fputc(0x77, f); fclose(f); } break; }
    case 3: case 4: unlink(file); break;
    case 5: snprintf(file, sizeof file, "%s/vk_pipelines-fp0.bin.parts.s0000.bin", dir); snprintf(other, sizeof other, "%s/vk_pipelines-fp0.bin.parts", dir); rename(file, other); break;   // an older host's: one file
    case 6: snprintf(file, sizeof file, "%s/vk_pipelines.keys.programs2", dir); truncate(file, 16 + 144 * 2 + (long)below(2)); break;
    case 7: snprintf(file, sizeof file, "%s/vk_pipelines-fp0.bin.parts.s0001.bin", dir); snprintf(other, sizeof other, "%s/vk_pipelines-fp0.bin.parts.s0007.bin", dir); rename(file, other); break;
    case 8: chmod(dir, 0500); break;
    default: break;
    }
}
static void preparing(uint32_t at) {
    static const uint32_t rams[] = {5000, 7900, 11000, 16384, 16384, 24000}, mb[] = {8192, 8192, 5000, 3000, 1500, 0};
    timed = yields = naps = 1;
    str_prewarm = "0"; cfg.pso.prewarm = 0; classic = one_in(12);
    cfg.pso.pso_prep = one_in(8) ? 0 : 1 + (int)below(2); cfg.pso.pso_prep_threads = 1 + (int)below(5); cfg.pso.pso_prep_cover = !one_in(4); cfg.pso.pso_prep_depth0 = switched();
    cfg.pso.pso_prep_min_avail_mb = one_in(3) ? 2000 : 1024; cfg.pso.pso_prep_stuck_s = one_in(3) ? 0 : 90; cfg.pso.pso_prep_guard = !one_in(6);
    cfg.pso.pso_parts_delta = !one_in(5); cfg.pso.pso_parts_keep_mb = one_in(4) ? 0 : 640;
    live.pso_prefetch_mode = (int)below(3); live.pcache_save_s = 1 + below(20);
    total_mb = rams[below(6)]; avail_mb = mb[below(6)]; backend = one_in(4) ? VKA_BACKEND_MALI_PANVK : 0;
    swings = (int)below(3); hangs = 0; skips_at = one_in(5) ? 1 + (int)below(30) : 0; depth_zero = (int)below(2);
    deadly = one_in(4) ? 1 + (int)below(2) : 0; refuses_pre = one_in(8) ? 1 + (int)below(2) : 0;
    pn_env_set_override("DM_VK_PSO_PREP_THREADS", one_in(3) ? "4" : NULL); pn_env_set_override("DM_VK_PSO_PREFETCH", one_in(3) ? "1" : NULL);
    pn_env_set_override("DM_VK_PSO_PARTS_KEEP_MB", cfg.pso.pso_parts_keep_mb ? NULL : "0"); pn_env_set_override("DM_VK_PSO_PARTS_RECLAIM", one_in(6) ? "0" : NULL);
#ifdef NEW
    cfg.pso.pso_careful = !deadly;
#endif
    // Here later starts look through closed shards from the lists' start, as the old C did not (generate.py --unknown): not with room for all of them
    static const uint32_t walks[] = {690, 716, 734, 747, 757, 778, 781, 790, 805, 821, 866};
    for (int i = 0; i < 11; i++) if (at == walks[i]) { total_mb = 24000; backend = 0; }
    if (layers >= 0) {   // (nothing goes wrong, and the draws are triangles, as what is prepared)
        swings = skips_at = deadly = refuses_pre = classic = depth_zero = 0; backend = 0; V.geom = 1;
        cfg.pso.pso_prep = 2; cfg.pso.pso_parts_delta = true; cfg.pso.pso_prep_depth0 = 0; total_mb = 16384; avail_mb = 8192;
#ifdef NEW
        cfg.shader.vs_layer = layers; cfg.pso.gs_fixed_topology = layers == 2;
        if (slow_way) { live.gpl_opt = true; live.gpl_giveup = 3; live.gpl_probe = 0; live.pso_prefetch_mode = 1; cfg.pso.pso_async = 1 + (int)below(2); defaults.parts_timed = true; }
        if (unkept) { naps = 0; cfg.pso.pso_prep = 1; cfg.pso.pso_prep_threads = 2; defaults.parts_unsure = true; }
#endif
    }
    if (unknown) {   // (a phone that does not merge its shards, and nothing goes wrong)
        swings = skips_at = deadly = refuses_pre = classic = depth_zero = 0; backend = 0;
        cfg.pso.pso_prep = 2; cfg.pso.pso_parts_delta = true; cfg.pso.pso_prep_depth0 = 0; cfg.pso.pso_parts_keep_mb = 640; total_mb = 11000; avail_mb = 8192;
    }
    if (!hanging) return;   // (generate.py --hangs) the driver hangs in some compiles and nothing else goes wrong. The old C kept nothing more of a step after that
    hangs = 1; swings = skips_at = deadly = refuses_pre = classic = depth_zero = 0;
    cfg.pso.pso_prep = 2; cfg.pso.pso_prep_guard = cfg.pso.pso_parts_delta = true; cfg.pso.pso_prep_stuck_s = 90; cfg.pso.pso_prep_depth0 = 0; cfg.pso.pso_parts_keep_mb = 640; total_mb = 16384;
    avail_mb = at % 3 ? 8192 : 3500;   // (3500: one thread)
    if (at % 3 == 1) { avail_mb = 5000; backend = VKA_BACKEND_MALI_PANVK; }   // (two threads, of which one works)
    keeps_cache = at % 2;
    swings = at % 4 == 3;   // (memory runs short now and then: shards are written while others compile)
}
static int shard(const char *dir, int i, uint8_t *all, size_t most) {   // how many parts it holds
    char file[128];
    snprintf(file, sizeof file, "%s/vk_pipelines-fp0.bin.parts.s%04d.bin", dir, i);
    FILE *f = fopen(file, "rb");
    int n = f ? ((int)fread(all, 1, most, f) - 32) / 8 : 0;
    if (f) fclose(f);
    return n;
}
static void without_index(const char *dir) {   // the first shard as six, and no index: what core-0.1.6 left
    char file[128];
    static uint8_t all[32 + 8 * 4096];
    int n = shard(dir, 0, all, sizeof all);
    for (int i = 0; n > 0 && i < 6; i++) {
        snprintf(file, sizeof file, "%s/vk_pipelines-fp0.bin.parts.s%04d.bin", dir, i);
        FILE *f = fopen(file, "wb");
        fwrite(all, 32, 1, f); fwrite(all + 32 + 8 * (n * i / 6), 8, (size_t)(n * (i + 1) / 6 - n * i / 6), f);
        fclose(f);
    }
    snprintf(file, sizeof file, "%s/vk_pipelines-fp0.bin.parts.sidx", dir);
    unlink(file);
}
static void in_the_shards(const char *dir) {
    static uint8_t all[32 + 8 * 4096];
    nkept_parts = 0;
    for (int i = 0; i < 40; i++) {
        int n = shard(dir, i, all, sizeof all);
        if (n > 0 && nkept_parts + n <= 8192) { memcpy(kept_parts + nkept_parts, all + 32, (size_t)n * 8); nkept_parts += n; }
    }
}
static void set_by_the_game(void) {
    const typeof(*progs) *p = &progs[below((uint32_t)nprogs)];
    static const uint64_t ms[] = {0, 1, 16, 300, 7000, 31000, 61000};
    vka_pso_prefetch(p->md, one_in(30) ? 7 : p->n);
    still += ms[below(one_in(3) ? 7 : 4)] * 1000000;
    if (one_in(25) && !hanging && !unknown && layers < 0) depth_zero = !depth_zero;
    vka_pso_save(0);
}
static void watched(void) {
    int out[5];
    vka_pso_watch(out);
    said("watched %d %d %d %d %d, progress %lld", out[0], out[1], out[2], out[3], out[4], (long long)nxhost_prewarm_progress());
}
static void draws(uint32_t at, const char *dir, int asked_) {
    rng = at * 0x9E3779B97F4A7C15 + 1;
    sum = 0xcbf29ce484222325;
    str_temp = dir;
    device(at); switches(); pipeline_device(at); cfg.pso.pcache_keep_pct = keep_pct;
    if (PREPARED(at)) { linking(at); preparing(at); }
    else if (at >= 330 && at < 570) linking(at);
    else if (LISTED(at)) {
        str_tag = plan.mesh_first && at % 7 == 0 ? "turnip" : NULL; V.xfb = below(2); classic = 0; guest_fp = 0;
        cfg.pso.pcache_disabled = false; cfg.pso.prewarm = plan.threads; cfg.pso.shaderwatch = plan.learning; cfg.pso.prewarm_seed = !one_in(5);
        if (one_in(4)) cfg.pso.prewarm_max = 6;
        defaults.prewarm_startup = below(2);
        if (plan.other_input) V.vin_dyn = !V.vin_dyn;
        has_live = 1; live.prewarm_keep = plan.keep;
        if (at >= 570) warming(at);
    }
    if (LISTED(at) && at % 2) {   // the quick menu asks before the configuration is there: it must not decide the switches
        has_cfg = 0;
        watched();
        if (at % 3 == 0) vka_pso_watch_learn(at % 4 == 1);
        has_cfg = 1;
    }
    opened();
    char line[4096] = "";
    int early = at >= 570 && !one_in(PREPARED(at) ? 12 : 4);   // the start waits for what it makes ahead only if it opens the cache itself
    // (with little memory the old C then waited without end for threads that waited for it)
    if (early) { if (one_in(8) && !hanging && !unknown && layers < 0 && (!avail_mb || avail_mb >= 2048)) nxhost_prewarm_skip(); vka_pso_prepare_launch(); watched(); }
    vka_pso_cache(); gpb_pso_line(line, sizeof line);   // the cache and the asynchronous threads: a first draw begins them too, but the old C and today's not at the same place in it
    if (at >= 210) {
        watched();
        if (!early && (!one_in(4) || unknown || layers >= 0)) vka_pso_prepare_launch();
        watched();
    }
    in_play = 1;
    struct { vka_shader *sh[VKA_NSTAGE]; vka_gkey k; } drawn[32];
    int n = 0;
    for (int i = 0; i < asked_; i++) {
        if (i % 16 == 5) { vka_pso_save(0); vka_pso_cache_note_made(i % 32 == 5 ? 2000000000 : 1000); }
        vka_shader *sh[VKA_NSTAGE];
        vka_layout l;
        if (PREPARED(at)) set_by_the_game();
        if (one_in(4)) {
            vka_shader *c = vka_shader_by_key(of_stage(DMSH_VK_STAGE_CS));
            if (!c) continue;
            memset(sh, 0, sizeof sh);
            sh[5] = c;
            int ok = vka_layout_of(sh, 1, &l);
            said_layout("compute layout", ok, &l);
            if (!ok) continue;
            if (at >= 330) said("dispatched first %llu, pending %d", (unsigned long long)(uintptr_t)vka_cs_pipeline_frame(c, &l MAY_SKIP), vka_pso_last_pending());
            said("compute %llu", (unsigned long long)(uintptr_t)vka_cs_pipeline(c, &l));
            uint64_t u = some(0x3ff), s = some(0x3ff) & ~u, f = some(0x3ff) & ~u & ~s;
            if (at >= 450) {   // one or two of the shader's own images, which can be retyped
                u = s = f = 0;
                for (unsigned b = 0; b < c->e->bind_count; b++) if (c->b[b].desc == 3 && !one_in(3)) *(uint64_t *[]){&u, &s, &f}[below(3)] |= 1ull << (c->b[b].binding & 63);
            }
            said("retyped %llu", (unsigned long long)(uintptr_t)vka_cs_pipeline_img(c, &l MAY_SKIP, u, s, f, f & some(0x3ff), 0));
            said("dispatched %llu, pending %d", (unsigned long long)(uintptr_t)vka_cs_pipeline_frame(c, &l MAY_SKIP), vka_pso_last_pending());
            continue;
        }
        vka_gkey k;
        if (n && (at < 450 ? one_in(4) : !one_in(3))) { int j = (int)below((uint32_t)(n < 32 ? n : 32)); memcpy(sh, drawn[j].sh, sizeof sh); k = drawn[j].k;
            if (at >= 450 && layers < 0) changed_by_one(sh, &k);
            else if (at >= 330 && k.ncolor && one_in(2)) k.att[0].mask ^= 1 + below(15);   // the same shaders for another output
        }
        else {
            const typeof(*progs) *p = PREPARED(at) && !one_in(4) ? &progs[below((uint32_t)nprogs)] : NULL;
            memset(sh, 0, sizeof sh);
            if (p ? !vka_shaders_by_keys(p->md, p->n, sh) || !sh[0] || sh[5] : !shaders_of_a_draw(sh)) continue;
            state_of_a_draw(sh, &k);
            if (layers >= 0) {   // the state that is prepared; lines are not, so with LINES the parts of a layer's geometry shader are to be missed
                k.topo = getenv("LINES") ? 1 + k.topo % 2 : 3 + k.topo % 3;
                k.samples = 1; k.gl_depth = 1; k.patch_cp = 0;
                k.fs_variant = k.alpha_func = k.a2c = k.depth_clamp = k.poly_mode = 0;
                k.vin_u = k.vin_s = 0; memset(k.tex_u, 0, sizeof k.tex_u); memset(k.tex_s, 0, sizeof k.tex_s);
            }
            memcpy(drawn[n % 32].sh, sh, sizeof sh); drawn[n++ % 32].k = k;
        }
        if (LISTED(at)) {
            if (V.xfb && !sh[7] && one_in(4)) sh[0] = capturing(sh[0]);
            if (i % 7 == 6) watched();
            if (i == 9 && one_in(3)) { vka_pso_watch_learn(one_in(3) ? 0 : 1); watched(); }
        }
        int ok = vka_layout_of(sh, 0, &l);
        said_layout("layout", ok, &l);
        if (!ok) continue;
        said("drawn with %llu, pending %d", (unsigned long long)(uintptr_t)vka_gfx_pipeline(sh, &l, &k), vka_pso_last_pending());
        if (at >= 330 && vka_pso_last_pending() == 1 && one_in(3)) {
            static const int whys[] = {PN_PSO_SYNC_SMALL, PN_PSO_SYNC_BUDGET, PN_PSO_SYNC_WRITES};
            VkPipeline now = vka_gfx_pipeline_now(sh, whys[below(3)], 3, 64, 64);
            said("not skipped: %llu, pending %d", (unsigned long long)(uintptr_t)now, vka_pso_last_pending());
        }
        if (at >= 330 && one_in(4)) run_threads();
        if (i == 40) vka_pso_save(1);
    }
#ifdef NEW
    if (unbound) {   // every pipeline comes, and every draw then has it or none for good
        for (int asked = 0; asked < 2; asked++) {   // (asked again: a draw's vertex shader may have been drawn as its capture variant alone)
            for (int t = 0; pn_vkb_missing() || pn_vkb_twins() || pn_vkb_ahead_running(); t++) {
                if (t > 15000) { printf("%u.%u stuck: %d missing, %llu twins, ahead %d\n", at_, run_, pn_vkb_missing(), (unsigned long long)pn_vkb_twins(), pn_vkb_ahead_running()); return; }
                struct timespec ms = {0, 1000000}; nanosleep(&ms, NULL);
            }
            for (int i = 0; i < n && i < 32; i++) {
                vka_layout l;
                if (!vka_layout_of(drawn[i].sh, 0, &l)) continue;
                VkPipeline p = vka_gfx_pipeline(drawn[i].sh, &l, &drawn[i].k);
                if (asked && (vka_pso_last_pending() || p != vka_gfx_pipeline(drawn[i].sh, &l, &drawn[i].k))) { printf("%u.%u a draw's pipeline never came\n", at_, run_); return; }
            }
        }
        printf("%u.%u ended\n", at_, run_);
        return;
    }
#endif
#ifdef NEW
    if (slow_way) {
        for (int turns = 400; turns; turns--) run_threads();
        int none = 0;
        for (int i = 0; i < n && i < 32; i++) {
            vka_layout l;
            if (vka_layout_of(drawn[i].sh, 0, &l)) none += !vka_gfx_pipeline(drawn[i].sh, &l, &drawn[i].k);
        }
        printf("%u.%u ended draws %d, parts %d, said %d, without %d\n", at_, run_, n < 32 ? n : 32, vertex_parts, way_said, none);
        return;
    }
    if (unkept) {
        printf("%u.%u ended begun %d of %d, made %d, unkept %d, shown %d\n", at_, run_, steps_begun, left_to_prepare, made_parts, unkept_said, step_seen);
        return;
    }
    if (layers >= 0) {
        printf("%u.%u ended missed %d, geometry %d\n", at_, run_, missed_parts, layer_stages);
        return;
    }
    if (unknown) {
        printf("%u.%u ended %d kept, compiled again %d before and %d in play, begun %d times, skipped %d\n", at_, run_, nkept_parts, again[0], again[1], walks, skipped);
        return;
    }
    if (hanging) {   // the step made and kept all but what it was given up in
        printf("%u.%u ended stopped %d left %d made %d given up %d\n", at_, run_, hanging == 2 || keeps_cache ? 0 : stopped_steps, hanging == 2 || keeps_cache ? 0 : left_to_prepare, made_parts, given_up);
        return;
    }
    if (careful) {   // every pipeline is there, but for those the driver refuses and those left out for good
        for (int turns = 200; turns; turns--) run_threads();
        int none = 0;
        for (int i = 0; i < n && i < 32; i++) {
            vka_layout l;
            if (vka_layout_of(drawn[i].sh, 0, &l)) none += !vka_gfx_pipeline(drawn[i].sh, &l, &drawn[i].k);
        }
        char skip[256];
        uint64_t w[8];
        int out = 0;
        snprintf(skip, sizeof skip, "%s.skip", pn_vkb_cache_path());
        FILE *f = fopen(skip, "rb");   // the compile guard's list: two words, then eight for each, the first its hits and kind
        if (f && !fseek(f, 16, SEEK_SET)) while (fread(w, sizeof w, 1, f) == 1) out += w[0] >> 32 == PN_COMPILE_CAREFUL && (uint32_t)w[0] == PN_COMPILE_HITS;
        if (f) fclose(f);
        printf("%u.%d ended careful %d left out %d without %d waiting %d\n", at_, run_, careful_made, out, none, pn_vkb_missing());
        fflush(stdout);
        _exit(7);   // the game runs
    }
#endif
    for (int turns = yields ? 200 : 1; turns; turns--) run_threads();
    vka_pso_save(1);
    tail(0);
    said_files(dir);
    if (at >= 210) watched();
    gpb_pso_line(line, sizeof line);
    said("%s", line);
    uint64_t lib, made_;
    gpb_create_stats(&lib, &made_);
    said("%llu on the frame path", (unsigned long long)made_);
    if (!timed) return;
    said("saves %016llx", (unsigned long long)saves);
    uint64_t none, frame, kept, skips, fill, save, wait, hybrid, linked;
    gpb_create_ns(&none, &frame); vka_pso_frame_waits(&kept, &skips, &fill); vka_pso_waits(&save, &wait); gpb_hybrid_stats(&hybrid, &linked, &none);
    said("the frame path waited %llu, %llu for draws not skipped, %llu for states, %llu saving, %llu for the prewarm; %llu skipped, %llu drawn with %llu linked ones",
         (unsigned long long)frame, (unsigned long long)kept, (unsigned long long)fill, (unsigned long long)save, (unsigned long long)wait, (unsigned long long)skips, (unsigned long long)hybrid,
         (unsigned long long)linked);
}

int main(int argc, char **argv) {
    char err[256];
    if (argc != 6 || !vka_shlib_open(&game, argv[1], NULL, NULL, NULL, NULL, err, sizeof err) || !vka_shlib_open(&mods, argv[2], NULL, NULL, NULL, NULL, err, sizeof err)) return 2;
    for (uint32_t i = 0; i < game.h->entry_count; i++) {
        int s = game.ent[i].stage;
        if (nstage[s] < 1024) by_stage[s][nstage[s]++] = game.ent[i].key;
    }
    str_lib = argv[1];
    snprintf(g_profile.id, sizeof g_profile.id, "%s", "HARNESS");
    trace = getenv("TRACE") != NULL; unbound = getenv("UNBOUND") != NULL; careful = getenv("CAREFUL") ? atoi(getenv("CAREFUL")) : 0; hanging = getenv("HANGS") != NULL; unknown = getenv("UNKNOWN") != NULL; layers = getenv("LAYERS") ? atoi(getenv("LAYERS")) : -1;
    if (getenv("SLOW")) { slow_way = atoi(getenv("SLOW")); layers = 0; }
    if (getenv("UNKEPT")) { unkept = atoi(getenv("UNKEPT")); layers = 0; }
    for (uint32_t at = (uint32_t)atoi(argv[4]); at < (uint32_t)atoi(argv[5]); at++) {
        char dir[64];
        snprintf(dir, sizeof dir, "files-%u", at);
        mkdir(dir, 0777);
        for (int run = 0; run < (careful ? 99 : at < 120 ? 2 : at < 330 || LISTED(at) ? 3 : PREPARED(at) ? (unkept ? 3 : hanging || layers >= 0 ? 2 : unknown ? 4 : 5) : 6); run++) {
            at_ = at; run_ = (uint32_t)run;
            if (LISTED(at)) planned(at, run, dir);
            else if (at >= 330) { str_cache = NULL; keep_pct = 50; cache_grows = cache_refuses = 0; str_lib = argv[1]; dm_vk_prewarm_seed_len = 0; if (PREPARED(at)) { lists(at, run, dir); between(at, run, dir); } }
            else if (at >= 120) changed_since(at, run, dir);
            fflush(stdout);
            pid_t child = fork();
            if (!child) {
                if (unbound || hanging) alarm(unbound ? 20 : 40);   // (a run that hangs)
                draws(at, dir, at < 120 ? 80 : at < 330 || LISTED(at) ? 24 : 40);
                if (!unbound && !careful && !hanging && !unknown && layers < 0) printf("%u.%d %lu %016llx\n", at, run, events, (unsigned long long)sum);
                fflush(stdout);
                _exit(0);
            }
            int end;
            waitpid(child, &end, 0);
            chmod(dir, 0777);
            if (unknown && !run) without_index(dir);
            if (unknown) in_the_shards(dir);
            if (careful && WIFEXITED(end) && WEXITSTATUS(end) == 7) break;
            if (end) printf("%u.%d died of %#x\n", at, run, end);
        }
    }
    return 0;
}
