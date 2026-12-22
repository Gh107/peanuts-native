// nxhost_vk_selftest replays rt-rendergraph's synthetic frames with in-memory shaders.
// It checks clears, textured draws, compute, readback, events and presentation without a game.
#if defined(__ANDROID__)
#include "vka.h"
#include "../../include/pn_rendergraph.h"
#include "../../include/pn_scheduler.h"
#include "vk_android.h"
#include "vka_selftest_spv.h"
#include "../nvn/nvn_gpu.h"
#include "../nvn/dmsh_chain.h"
#include "../nvn/dmsh_chain_vk.h"
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include "../../include/pn_engine_config.h"

void gpb_pso_line(char *out, size_t n);   // vka_pso.c
uint64_t vka_latency_begin(uint64_t frame, uint64_t period, const uint64_t *tickets);   // vka_present.c
static int wait_submission(void) {
    if (gpb_wait(gpb_sub_commit(), 2000000000ull)) return 1;
    gpb_finish();
    return 0;
}
static uint8_t *rec(uint8_t *p, uint32_t op, const void *a, uint32_t n) {
    op_hdr h = {op, (8 + n + 7) & ~7u}; memcpy(p, &h, 8); if (n) memcpy(p + 8, a, n); memset(p + 8 + n, 0, h.size - 8 - n); return p + h.size;
}
// ---------- The selftest's own shader library ----------
#define K_VS 0x5e1f7e5700000001ull
#define K_FS 0x5e1f7e5700000002ull
#define K_CS 0x5e1f7e5700000003ull
static const float TINT[4] = {1, 0, 1, 1};   // the fragment shader's c1: a white texel comes out magenta
static uint8_t *lib_make(size_t *size) {
    enum { NE = 3, NB = 6, NM = 3 };
    size_t eo = DMSH_VK_HEADER_SIZE, bo = eo + NE * DMSH_VK_ENTRY_SIZE, mo = bo + NB * DMSH_VK_BIND_SIZE, blo = (mo + NM * DMSH_VK_MOD_SIZE + 15) & ~(size_t)15;
    size_t m0 = 0, m1 = (m0 + sizeof SPV_TRI_VERT + 15) & ~(size_t)15, m2 = (m1 + sizeof SPV_TRI_FRAG + 15) & ~(size_t)15, c1 = (m2 + sizeof SPV_FILL_COMP + 15) & ~(size_t)15, blob = c1 + 16;
    uint8_t *L = calloc(1, blo + blob); *size = blo + blob;
    dmsh_vk_header *h = (dmsh_vk_header *)L;
    h->magic = DMSH_VK_LIB_MAGIC; h->version = DMSH_VK_LIB_VERSION;
    memcpy(h->chain, DMSH_CHAIN, strlen(DMSH_CHAIN)); memcpy(h->vk_chain, DMSH_VK_CHAIN, strlen(DMSH_VK_CHAIN)); memcpy(h->game, "selftest", 8); memcpy(h->inputs, "selftest", 8);
    h->entry_count = NE; h->entry_off = (uint32_t)eo; h->bind_count = NB; h->bind_off = (uint32_t)bo; h->mod_count = NM; h->mod_off = (uint32_t)mo; h->blob_off = blo; h->blob_size = blob;
    dmsh_vk_entry *e = (dmsh_vk_entry *)(L + eo);
    e[0] = (dmsh_vk_entry){.key = K_VS, .stage = DMSH_VK_STAGE_VS, .mod_count = 1, .mod = 0, .bind = 0, .bind_count = 1, .flags = DMSH_VK_F_GL_DEPTH, .vin_mask = 3};
    e[1] = (dmsh_vk_entry){.key = K_FS, .stage = DMSH_VK_STAGE_FS, .mod_count = 1, .mod = 1, .bind = 1, .bind_count = 3, .fout_mask = 1, .flags = DMSH_VK_F_ALPHA_TEST, .c1_off = (uint32_t)c1, .c1_len = 16};
    e[2] = (dmsh_vk_entry){.key = K_CS, .stage = DMSH_VK_STAGE_CS, .mod_count = 1, .mod = 2, .bind = 4, .bind_count = 2, .local = {64, 1, 1}};
    dmsh_vk_bind *b = (dmsh_vk_bind *)(L + bo);
    b[0] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_CBUF, .desc = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .binding = 0, .count = 1, .reg = 0, .soff = 0xFFFF};
    b[1] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_TEX, .desc = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, .binding = DMSH_VK_STAGE_FS * DMSH_VK_STAGE_BINDINGS, .count = 1, .reg = 0,
                          .skind = DMSH_VK_KIND_SAMP_TEX, .sreg = 0, .dim = 1 /* 2D */, .soff = 0};
    b[2] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_C1, .desc = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .binding = DMSH_VK_STAGE_FS * DMSH_VK_STAGE_BINDINGS + 1, .count = 1, .reg = -1, .soff = 0xFFFF};
    b[3] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_SUPPORT, .desc = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .binding = DMSH_VK_STAGE_FS * DMSH_VK_STAGE_BINDINGS + 2, .count = 1, .reg = -1, .soff = 0xFFFF};
    b[5] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_SBUF, .desc = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .binding = 0, .count = 1, .reg = 0, .flags = DMSH_VK_BF_RW, .soff = 0xFFFF};
    b[4] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_DRVCB, .desc = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .binding = 1, .count = 1, .reg = 0, .soff = 0xFFFF};
    dmsh_vk_module *m = (dmsh_vk_module *)(L + mo);
    m[0] = (dmsh_vk_module){(uint32_t)m0, sizeof SPV_TRI_VERT, sizeof SPV_TRI_VERT, DMSH_VK_MOD_BASE, DMSH_VK_CODEC_RAW, 0};
    m[1] = (dmsh_vk_module){(uint32_t)m1, sizeof SPV_TRI_FRAG, sizeof SPV_TRI_FRAG, DMSH_VK_MOD_BASE, DMSH_VK_CODEC_RAW, 0};
    m[2] = (dmsh_vk_module){(uint32_t)m2, sizeof SPV_FILL_COMP, sizeof SPV_FILL_COMP, DMSH_VK_MOD_BASE, DMSH_VK_CODEC_RAW, 0};
    memcpy(L + blo + m0, SPV_TRI_VERT, sizeof SPV_TRI_VERT); memcpy(L + blo + m1, SPV_TRI_FRAG, sizeof SPV_TRI_FRAG); memcpy(L + blo + m2, SPV_FILL_COMP, sizeof SPV_FILL_COMP);
    memcpy(L + blo + c1, TINT, sizeof TINT);
    return L;
}

// a resident 16x16 mip copied into a new 32x32 texture, followed by a CPU fill of level 0 with no flush. Read both back through Vulkan.
static int streamed_mip_test(uint8_t *cmd, uint8_t *rb) {
    // A real NVN pool: it has a liveness generation and its writes go through the same dirty-page tracking as the game's.
    unsigned long bytes; const struct { const char *name; void *fn; } *api = plat_table("swnvn", &bytes);
    PFNNVNMEMORYPOOLINITIALIZEPROC init = NULL; PFNNVNMEMORYPOOLFINALIZEPROC fini = NULL;
    for (size_t i = 0; i < bytes / sizeof *api; i++) {
        if (!strcmp(api[i].name, "nvnMemoryPoolInitialize")) init = (PFNNVNMEMORYPOOLINITIALIZEPROC)api[i].fn;
        if (!strcmp(api[i].name, "nvnMemoryPoolFinalize")) fini = (PFNNVNMEMORYPOOLFINALIZEPROC)api[i].fn;
    }
    if (!init || !fini) return 1;
    size_t size = 2u << 16; uint8_t *mem = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (mem == MAP_FAILED) return 1;
    NVNmemoryPool pool; pool_builder_t pb = {.flags = NVN_MEMORY_POOL_FLAGS_CPU_UNCACHED | NVN_MEMORY_POOL_FLAGS_GPU_CACHED, .mem = mem, .size = size};
    if (!init(&pool, (const NVNmemoryPoolBuilder *)&pb)) { munmap(mem, size); return 1; }
    tex_t s = {.magic = MAGIC('T','E','X',0), .pool = (pool_t *)&pool, .mem = mem, .serial = nvn_new_serial(),
               .d = {.target = NVN_TEXTURE_TARGET_2D, .format = NVN_FORMAT_RGBA8, .flags = NVN_TEXTURE_FLAGS_SPARSE, .width = 16, .height = 16, .depth = 1, .levels = 1}};
    tex_t d = s; d.mem += 65536; d.off = 65536; d.d.width = d.d.height = 32; d.d.levels = 2; d.serial = nvn_new_serial();
    nvn_tex_layout(&s.d, &s.L); nvn_tex_layout(&d.d, &d.L);
    memset(s.mem, 0x55, s.L.size); gpb_tex_init(&s); gpb_tex_init(&d); gpb_tex_cpu_written(&s); gpb_tex_cpu_written(&d);
    p_copy_t2t c = {.src = &s, .dst = &d, .has_dv = 1, .dv = {.set_levels = 1, .base_level = 1, .nlevels = 1}, .sr = {0,0,0,16,16,1}, .dr = {0,0,0,16,16,1}};
    uint8_t *p = rec(cmd, OP_COPY_T2T, &c, sizeof c); rec(p, OP_END, NULL, 0);
    gpb_sub_begin(); gpb_exec(cmd); int ok = wait_submission();
    uint64_t level1 = nvn_tex_level_offset(&d.d, 1);
    if (ok) {
        // Mark the pages and lift protection before writing (the selftest runs without the game's fault handler). No gpb_tex_cpu_written / descriptor change.
        dm_guest_write_prepare(d.mem, level1); memset(d.mem, 0xaa, level1);
        p_copy_b2t read = {.tex = &d, .src = (uintptr_t)rb, .r = {0,0,0,1,1,1}};
        p = rec(cmd, OP_COPY_T2B, &read, sizeof read); read.has_view = 1; read.view = c.dv; read.src += 16;
        p = rec(p, OP_COPY_T2B, &read, sizeof read); rec(p, OP_END, NULL, 0);
        gpb_sub_begin(); gpb_exec(cmd); ok = wait_submission();
    }
    uint32_t fine, coarse; memcpy(&fine, rb, 4); memcpy(&coarse, rb + 16, 4);
    ok = ok && fine == 0xaaaaaaaau && coarse == 0x55555555u && d.mem[level1] == 0x55;
    VLOG("selftest: streamed mip: fine %08x, copied %08x, guest copy %02x: %s", fine, coarse, d.mem[level1], ok ? "passed" : "FAILED");
    gpb_tex_release(&s); gpb_tex_release(&d); fini(&pool); munmap(mem, size);
    return !ok;
}
static int submit_texture(uint8_t *cmd, unsigned phase, tex_t *t, tex_t *scaled, uint8_t *rb) {
    PnTestFrame f = {.target = (uintptr_t)t, .readback = (uintptr_t)rb};
    if (!pn_rg_test_commands(cmd, phase, f, (uintptr_t)scaled)) return 0;
    gpb_sub_begin(); gpb_exec(cmd);
    return wait_submission();
}
static int draw_texture_regressions(uint8_t *cmd, uint8_t *mem, uint8_t *rb) {
    tex_t t = {.magic = MAGIC('T', 'E', 'X', 0), .mem = mem, .serial = nvn_new_serial(),
               .d = {.target = NVN_TEXTURE_TARGET_2D, .format = NVN_FORMAT_RGBA8, .flags = NVN_TEXTURE_FLAGS_COMPRESSIBLE,
                     .width = 32, .height = 32, .depth = 1, .levels = 2}};
    nvn_tex_layout(&t.d, &t.L);
    gpb_tex_init(&t);
    gpb_reg_tex(301, &t, NULL);   // both mips are visible; only the sampler excludes the destination
    samp_par pinned = {.minf = NVN_MIN_FILTER_NEAREST_MIPMAP_NEAREST, .magf = NVN_MAG_FILTER_NEAREST,
                       .lod_min = 0, .lod_max = 0, .aniso = 1};
    gpb_reg_samp(6, &pinned);

    tex_t scaled;
    if (vka_rs_on()) {
        scaled = (tex_t){.magic = t.magic, .mem = mem + 65536, .serial = nvn_new_serial(), .d = t.d};
        scaled.d.width = 129;
        scaled.d.levels = 1;
        nvn_tex_layout(&scaled.d, &scaled.L);
        gpb_tex_init(&scaled);
    }
    int queries = vka_oq_on();
    int ok = submit_texture(cmd, 1, &t, vka_rs_on() ? &scaled : NULL, rb);
    if (vka_rs_on()) {
        vka_img *im = ok ? vka_tex_acquire(scaled.serial) : NULL;
        ok = im && im->gpu_owned && im->w == vkrs_dim(129, vka_rs_q) && im->h == vkrs_dim(32, vka_rs_q);
        vka_tex_drop(im);
        if (ok) ok = submit_texture(cmd, 2, &t, &scaled, rb);
        gpb_tex_release(&scaled);
    }
    uint64_t pair[4] = {1, 0, 2, 0};
    memcpy(rb + 128, pair, sizeof pair);
    if (ok) ok = submit_texture(cmd, 3, &t, NULL, rb);
    VkPhysicalDeviceFeatures2 features = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2};
    vk.vkGetPhysicalDeviceFeatures2(V.pd, &features);
    uint32_t failures = ok ? pn_rg_test_failures(rb, true, vka_rs_on() ? vka_rs_q : 0, queries, features.features.occlusionQueryPrecise) : UINT32_MAX;
    VLOG("selftest: DrawTexture failures (mip, samples, scale, condition): %#x", failures >> 4);
    gpb_tex_release(&t);
    return failures != 0;
}
int nxhost_vk_selftest(ANativeWindow *w, int frames) {
    if (w) nxhost_set_window(w);
    if (!vka_init()) { VRED("selftest: no Vulkan device"); return 1; }
    int bad = 0;
    size_t sz = 64u << 20;
    uint8_t *base = mmap(NULL, sz, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0), *anon = base;
    if (base == MAP_FAILED) { VRED("selftest: no address space"); return 1; }
    gpb_pool_add(base, sz); gpb_pool_need(base, sz, "the selftest");   // places the pool's pages (anonymous memory until now), as a game's pool once the GPU is given its address
    int placed = vka_addr((uintptr_t)base, sz, NULL, NULL, NULL), mapped = 0;
    if (!placed) {   // no placed maps (an emulator): the replay's draws are still checked, on a mapped allocation where the driver put it. The placed check stays failed
        gpb_pool_del(base);
        uint8_t *m = vka_mem_mapped(sz);
        if (m) { base = m; mapped = 1; }
    }
    VLOG("selftest: %zu MiB of guest memory at %p, %s", sz >> 20, (void *)base, placed ? "placed Vulkan memory" : mapped ? "NOT placed (no placed maps): a mapped Vulkan allocation instead, for the other checks" : "anonymous (no placed maps: the GPU cannot see it)");
    if (!placed) bad++;
    if (!placed) gpb_pool_add(base, sz);
    VkDeviceAddress bda = 0; if (vka_pool_bda((uintptr_t)base + 4096, &bda)) VLOG("selftest: pool byte 4096 at device address %#llx", (unsigned long long)bda);

    // The window texture, at the pool's start
    tex_t t; memset(&t, 0, sizeof t);
    t.magic = MAGIC('T', 'E', 'X', 0); t.d.target = NVN_TEXTURE_TARGET_2D; t.d.format = NVN_FORMAT_RGBA8; t.d.flags = NVN_TEXTURE_FLAGS_DISPLAY | NVN_TEXTURE_FLAGS_COMPRESSIBLE;
    // The checker and scissor checks read exact guest texels. IMAGE targets keep their native dimensions.
    // draw_texture_regressions uses a separate scalable target for the first-write check.
    if (vka_rs_on()) t.d.flags |= NVN_TEXTURE_FLAGS_IMAGE;
    t.d.width = 1280; t.d.height = 720; t.d.depth = 1; t.d.levels = 1;
    nvn_tex_layout(&t.d, &t.L); t.mem = base; t.serial = nvn_new_serial(); gpb_tex_init(&t);
    uint8_t *rb = base + (32u << 20); volatile uint32_t *ev = (volatile uint32_t *)(base + (48u << 20));

    // The draw: a 64x64 linear RGBA8 checkerboard (8-texel cells, opaque white where the cell's x + y is even, transparent black elsewhere: the alpha test, GREATER than 0.5, drops those) registered as texture ID 300 with sampler ID 5
    // (linear, repeat), a triangle of three vertices (position xy, uv: 16 bytes each), the vertex stage's uniform buffer (rotation cos / sin, scale) in four slots   // linear, for the edge check below
    uint8_t *texmem = base + (36u << 20), *vbuf = base + (40u << 20), *ubo = base + (41u << 20); uint32_t *sbuf = (uint32_t *)(base + (42u << 20));
    for (int y = 0; y < 64; y++) for (int x = 0; x < 64; x++) { uint32_t v = ((x >> 3) + (y >> 3)) & 1 ? 0x00000000u : 0xffffffffu; memcpy(texmem + 4 * (64 * y + x), &v, 4); }
    tex_t ct; memset(&ct, 0, sizeof ct);
    ct.magic = MAGIC('T', 'E', 'X', 0); ct.d.target = NVN_TEXTURE_TARGET_2D; ct.d.format = NVN_FORMAT_RGBA8; ct.d.flags = NVN_TEXTURE_FLAGS_LINEAR; ct.d.stride = 256;
    ct.d.width = 64; ct.d.height = 64; ct.d.depth = 1; ct.d.levels = 1;
    nvn_tex_layout(&ct.d, &ct.L); ct.mem = texmem; ct.serial = nvn_new_serial(); gpb_tex_init(&ct);
    gpb_tex_cpu_written(&ct); gpb_reg_tex(300, &ct, NULL);
    samp_par sp; memset(&sp, 0, sizeof sp); sp.minf = NVN_MIN_FILTER_LINEAR; sp.magf = NVN_MAG_FILTER_LINEAR; sp.ws = sp.wt = sp.wr = NVN_WRAP_MODE_REPEAT; sp.lod_max = 1000; sp.aniso = 1;   // sampler chosen by the view format
    gpb_reg_samp(5, &sp);
    // a direct binding needs this sampler before any submission has made the bindless tables.
    if (!vka_samp_id_rec(5, VK_FORMAT_R8G8B8A8_UNORM)) { VRED("selftest: no linear sampler for a direct texture binding"); bad++; }
    // uv = position / 2 + 0.8125: the triangle's centre (the origin, the window's centre) samples texel (52, 52), the middle of an even cell
    static const float tri[3][2] = {{-0.7f, -0.6f}, {0.7f, -0.6f}, {0.0f, 0.8f}};
    for (int i = 0; i < 3; i++) { float v[4] = {tri[i][0], tri[i][1], tri[i][0] * 0.5f + 0.8125f, tri[i][1] * 0.5f + 0.8125f}; memcpy(vbuf + 16 * i, v, 16); }

    // The library (kept for the process: the shaders made from it point into it) and its program objects
    static uint8_t *limg; static size_t lsz; static vka_shlib L; static int lib_ok = -1; char err[200] = "";
    if (lib_ok < 0) { limg = lib_make(&lsz); lib_ok = vka_shlib_check(&L, limg, lsz, DMSH_CHAIN, DMSH_VK_CHAIN, NULL, NULL, err, sizeof err); }
    if (!lib_ok) { VRED("selftest: its own shader library is refused: %s", err); bad++; }
    vka_progsh gps, cps; memset(&gps, 0, sizeof gps); memset(&cps, 0, sizeof cps);
    if (lib_ok) { gps.sh[0] = vka_shader_make(&L, K_VS); gps.sh[1] = vka_shader_make(&L, K_FS); cps.sh[5] = vka_shader_make(&L, K_CS); }
    int shaders = gps.sh[0] && gps.sh[1] && cps.sh[5];
    if (!shaders) bad++;
    prog_t gp, cp; memset(&gp, 0, sizeof gp); memset(&cp, 0, sizeof cp);
    gp.magic = cp.magic = MAGIC('P', 'R', 'O', 'G'); gp.nstage = 2; cp.nstage = 1; gp.serial = nvn_new_serial(); cp.serial = nvn_new_serial();
    vka_prog_put(gp.serial, &gps); vka_prog_put(cp.serial, &cps);
    VLOG("selftest: shaders %s; push descriptors %s, vertex input dynamic state %s, null descriptors %s", shaders ? "made" : "MISSING", V.push_desc ? "yes" : "no", V.vin_dyn ? "yes" : "no", V.null_desc ? "yes" : "no");

    vka_draw_force(1);
    _Alignas(8) uint8_t cmd[4][8192];   // The worker retains each command pointer until its fence.
    uint64_t q = nvn_new_serial(), last = 0, fences[4] = {0};
    if (frames <= 0) frames = 1;
    for (int f = 0; f < frames; f++) {
        if (fences[f & 3] && !gpb_wait(fences[f & 3], 2000000000ull)) {
            bad++;
            break;
        }
        float a = (float)(f * 2 * M_PI / 360.0), u[8] = {cosf(a), sinf(a), 0, 0, 0.5f * 720 / 1280, 0.5f, 0, 0};   // a turn every 6 s, the aspect kept
        memcpy(ubo + 256 * (f & 3), u, sizeof u);
        PnLatencyScene scene = PN_SCHED(pn_sched_latency_benchmark(f), ((PnLatencyScene){1, 1, 0}));   // one plain draw a frame unless DM_VK_LATENCY is on
        if (PN_SCHED(pn_sched_latency_on(), 0)) { gpb_set_frame(f + 1); vka_latency_begin(f + 1, 16666667, NULL); }
        PnTestFrame frame = {.target = (uintptr_t)&t, .graphics = (uintptr_t)&gp, .compute = (uintptr_t)&cp,
            .vertices = (uintptr_t)vbuf, .uniform = (uintptr_t)ubo + 256 * (f & 3), .storage = (uintptr_t)sbuf,
            .event = (uintptr_t)ev, .readback = (uintptr_t)rb, .frame = f,
            .draws = scene.draws, .instances = scene.instances, .green = scene.green};
        if (!pn_rg_test_commands(cmd[f & 3], 0, frame, 0)) { bad++; break; }
        gpb_queue_activate(q);
        gpb_sub_begin(); gpb_exec(cmd[f & 3]); uint64_t fence = gpb_sub_commit();
        fences[f & 3] = fence;
        if (f == 0) {
            int ok = gpb_wait(fence, 2000000000ull);
            uint64_t nd, ns, nc; vka_draw_stats(&nd, &ns, &nc, NULL);
            uint32_t failures = ok ? pn_rg_test_failures(rb, false, 0, false, false) : UINT32_MAX;
            VLOG("selftest: frame failures (window, checker, filter, scissor): %#x, draws %llu, dispatches %llu", failures, (unsigned long long)nd, (unsigned long long)nc);
            bad += failures || *ev != 1 || nd != 1 || nc != 1 || sbuf[5] != 4005 || sbuf[255] != 4255;
        }
        uint64_t tk = gpb_present(&t, 1 / 60.0, NULL);
        if (last) gpb_present_wait(last);   // at most two presents in flight, as a double-buffered game
        last = tk;
    }
    gpb_present_flush(); gpb_finish();
    bad += draw_texture_regressions(cmd[0], base + (44u << 20), rb + 128);
    bad += streamed_mip_test(cmd[0], rb + 64);   
    // DM_VK_SHLIB=<a game's dmsh_vk.lib>: every shader of it through this device's compiler (any game's library: the chain must match, the game is not checked)
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    const char *gl = vka_rt_str(PnConfigStrId_Shlib);
    if (gl && *gl) {
        static vka_shlib G; char e2[256];
        if (!vka_shlib_open(&G, gl, DMSH_CHAIN, DMSH_VK_CHAIN, NULL, NULL, e2, sizeof e2)) { VRED("selftest: shader library %s refused: %s", gl, e2); bad++; }
        else { char game[17]; vka_shlib_str(G.h->game, game); VLOG("selftest: shader library %s (game %s)", gl, game); bad += vka_shlib_check_all(&G) != 0; }
    }
#endif
    char pl[200]; gpb_pso_line(pl, sizeof pl);
    VLOG("selftest: %d frames presented to %s; %s; %s", frames, gpb_has_window() ? "the window" : "no window (dropped)", pl, bad ? "FAILED" : "passed");
    gpb_prog_release(&gp); gpb_prog_release(&cp);
    gpb_tex_release(&ct); gpb_tex_release(&t); gpb_pool_del(base);
    if (!mapped) munmap(anon, sz);
    vka_draw_force(0);
    return bad;
}
#endif
