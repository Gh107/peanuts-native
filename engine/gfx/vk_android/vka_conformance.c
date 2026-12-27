// nxhost_vk_conformance: standalone synthetic Multi-GPU & runtime conformance runner (no game data required).
// Runs a modular scenario registry (hal.probe, hal.adaptive, hal.watchdog, mem.alias, mem.leak_10k, tex.rgba_bcn, tex.bcn_copy, tex.layers, tex.rt_linger, rg.coalesce, perf.soak, fg.chain_smoke, gfx.clear.readback, queue.waits, buf.fill, tex.lone_rt, gfx.depth_equal, pipe.bake_once)
// and emits a privacy-safe "peanuts-conformance/2" JSON report embedding hal.probe's driver_profile and memory/thermal context.
#if defined(__ANDROID__)
#include "vka.h"
#include "vk_android.h"
#include "vka_hal.h"
#include "vka_selftest_spv.h"
#include "../../include/pn_gpu_hal.h"
#include "../../include/pn_scheduler.h"
#if defined(TESTLAB_INJECT_DEVLOST) && defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"   // (hal.watchdog's injected device loss keeps the host running: hang_exit)
#endif
#ifdef NX_LSFG
#include "lsfg/lsfg.h"
#endif
#include "../nvn/nvn_gpu.h"
#include "../nvn/dmsh_chain.h"
#include "../nvn/dmsh_chain_vk.h"
#include <android/api-level.h>
#include <fcntl.h>
#include <math.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/system_properties.h>
#include <time.h>
#include <unistd.h>

typedef enum {
    CONF_PASS = 0,
    CONF_FAIL = 1,
    CONF_SKIP = 2,
    CONF_PASS_FALLBACK = 3,
} conf_status_t;

#define CM_PASS1_OK          (1ull << 0)
#define CM_PASS2_OK          (1ull << 1)
#define CM_CYCLES            (1ull << 2)
#define CM_RSS_DELTA_MB      (1ull << 3)
#define CM_PLACED_DELTA_B    (1ull << 4)
#define CM_RGBA8_OK          (1ull << 5)
#define CM_BCN_NATIVE_COUNT  (1ull << 6)
#define CM_BCN_SW_FALLBACK   (1ull << 7)
#define CM_BC1_MAX_DIFF      (1ull << 8)
#define CM_ITERATIONS        (1ull << 9)
#define CM_BAD_COUNT         (1ull << 10)
#define CM_RP_DELTA          (1ull << 11)
#define CM_BAR_FULL_DELTA    (1ull << 12)
#define CM_BAR_SCOPED_DELTA  (1ull << 13)
#define CM_BAR_KEPT_DELTA    (1ull << 14)
#define CM_BAR_KEEP_ON       (1ull << 15)
#define CM_PIXEL_OK          (1ull << 16)
#define CM_FRAMES            (1ull << 17)
#define CM_FPS_AVG           (1ull << 18)
#define CM_CPU_FRAME_MS      (1ull << 19)
#define CM_GPU_FRAME_MS      (1ull << 20)
#define CM_POWER_W_AVG       (1ull << 21)
#define CM_TEMP_DELTA_C      (1ull << 22)
#define CM_WARMUP_RSS_MB     (1ull << 23)
#define CM_PLATEAU_RSS_MB    (1ull << 24)
#define CM_SLOPE_RSS_MB      (1ull << 25)
#define CM_TIMED_OUT         (1ull << 26)
#define CM_NATIVE_TESTED     (1ull << 27)
#define CM_DUMMY_OK          (1ull << 28)
#define CM_SLABS             (1ull << 29)
#define CM_PCACHE_HITS       (1ull << 30)
#define CM_REBUILD_FAIL      (1ull << 31)
#define CM_FULL_PX_DIFF      (1ull << 32)
#define CM_SCISSOR_PX_DIFF   (1ull << 33)
#define CM_READBACK_OK       (1ull << 34)
#define CM_BCN_COPY_MAX_DIFF (1ull << 35)
#define CM_SLOW_PATH_WAITS   (1ull << 36)
#define CM_MIRROR_OK         (1ull << 37)
#define CM_WD_NAMED          (1ull << 38)
#define CM_WD_MAX_AGE_MS     (1ull << 39)
#define CM_WD_CRUMB_OK       (1ull << 40)

typedef struct {
    uint64_t rp_delta;
    uint64_t bar_full_delta;
    uint64_t bar_scoped_delta;
    uint64_t bar_kept_delta;
    double fps_avg;
    double cpu_frame_ms;
    double gpu_frame_ms;
    double power_w_avg;
    double rss_delta_mb;
    double rss_peak_mb;
    double temp_delta_c;
    double warmup_rss_mb;
    double plateau_rss_mb;
    double slope_rss_mb;
    long long placed_delta_b;
    long mem_available_end_mb;
    uint64_t metrics_mask;
    int has_rp_metrics;
    int has_perf_metrics;
    int simulated;
    int pass1_ok;
    int pass2_ok;
    int cycles;
    int rgba8_ok;
    int bcn_native_count;
    int bcn_sw_fallback;
    int bc1_max_diff;
    int iterations;
    int bad_count;
    int bar_keep_on;
    int pixel_ok;
    int frames;
    int timed_out;
    int native_tested;
    int dummy_ok;
    int slabs;
    int pcache_hits;
    int rebuild_fail;
    int full_px_diff;
    int scissor_px_diff;
    int readback_ok;
    int bcn_copy_max_diff;
    int slow_path_waits;
    int mirror_ok;
    int wd_named;
    int wd_max_age_ms;
    int wd_crumb_ok;
    char path[32];
    char detail[256];
} conf_res_t;

typedef struct {
    const char *id;
    int version;
    const char *category;
    const char *description;
    conf_status_t (*run)(ANativeWindow *w, conf_res_t *out);
} conf_scenario_t;

// ---------- Shared helpers ----------

static uint64_t conf_mono_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

static double conf_rss_mb(void) {
    FILE *f = fopen("/proc/self/statm", "r");
    if (!f) return 0.0;
    unsigned long size_p = 0, res_p = 0;
    int ok = fscanf(f, "%lu %lu", &size_p, &res_p) == 2;
    fclose(f);
    if (!ok) return 0.0;
    long pg = sysconf(_SC_PAGESIZE);
    return (double)res_p * (double)(pg > 0 ? pg : 4096) / 1048576.0;
}

static void conf_rss_breakdown_mb(double *anon_mb, double *file_mb, double *shmem_mb) {
    double anon = 0.0, file = 0.0, shmem = 0.0;
    FILE *f = fopen("/proc/self/status", "r");
    if (f) {
        char line[128];
        while (fgets(line, sizeof line, f)) {
            long val = 0;
            if (!strncmp(line, "RssAnon:", 8) && sscanf(line + 8, "%ld", &val) == 1) {
                anon = (double)val / 1024.0;
            } else if (!strncmp(line, "RssFile:", 8) && sscanf(line + 8, "%ld", &val) == 1) {
                file = (double)val / 1024.0;
            } else if (!strncmp(line, "RssShmem:", 9) && sscanf(line + 9, "%ld", &val) == 1) {
                shmem = (double)val / 1024.0;
            }
        }
        fclose(f);
    }
    if (anon_mb) *anon_mb = anon;
    if (file_mb) *file_mb = file;
    if (shmem_mb) *shmem_mb = shmem;
}

static double conf_temp_c(void) {
    for (int z = 0; z < 16; z++) {
        char path[64], type[48] = "";
        snprintf(path, sizeof path, "/sys/class/thermal/thermal_zone%d/type", z);
        FILE *ft = fopen(path, "r");
        if (!ft) continue;
        if (!fgets(type, sizeof type, ft)) type[0] = 0;
        fclose(ft);
        if (!strstr(type, "gpu") && !strstr(type, "GPU") && !strstr(type, "soc") && !strstr(type, "cpu")) continue;
        snprintf(path, sizeof path, "/sys/class/thermal/thermal_zone%d/temp", z);
        FILE *f = fopen(path, "r");
        if (!f) continue;
        long mv = 0;
        int ok = fscanf(f, "%ld", &mv) == 1;
        fclose(f);
        if (ok && mv > 0) return mv > 1000 ? (double)mv / 1000.0 : (double)mv;
    }
    return 0.0;
}

static int conf_read_long(const char *path, long long *out) {
    FILE *f = fopen(path, "r");
    if (!f) return 0;
    long long v = 0;
    int ok = fscanf(f, "%lld", &v) == 1;
    fclose(f);
    if (ok) *out = v;
    return ok;
}

static double conf_power_w(void) {
    long long p = 0, cur = 0, volt = 0;
    if (conf_read_long("/sys/class/power_supply/battery/current_now", &cur) && cur != 0 &&
        conf_read_long("/sys/class/power_supply/battery/voltage_now", &volt) && volt > 0) {
        double ca = fabs((double)cur);
        double va = (double)volt;
        double amps = ca / 1e6;
        double volts = va < 20000.0 ? va / 1e3 : va / 1e6;
        return amps * volts;
    }
    if (conf_read_long("/sys/class/power_supply/battery/power_now", &p) && p != 0) {
        return fabs((double)p) / 1e6;
    }
    return 0.0;
}

static uint8_t *conf_rec(uint8_t *p, const uint8_t *end, uint32_t op, const void *a, uint32_t n) {
    if (!p || !end || p > end) return NULL;
    if (n > UINT32_MAX - 15u) return NULL;
    uint32_t sz = (8u + n + 7u) & ~7u;
    if ((size_t)(end - p) < sz) return NULL;
    op_hdr h = {op, sz};
    memcpy(p, &h, 8);
    if (n && a) memcpy(p + 8, a, n);
    else if (n) memset(p + 8, 0, n);
    if (sz > 8u + n) memset(p + 8 + n, 0, sz - 8u - n);
    return p + sz;
}

typedef struct {
    uint8_t *base;
    uint8_t *anon;
    size_t size;
    int placed;
    int mapped;
} conf_pool_t;

// As a game's memory goes (hle_svc.c guest_release): first what is still placed over it. Else the next mmap there has pages the GPU does not write, taken for placed ones
static void conf_unmap(uint8_t *mem, size_t size) {
    vka_mem_release((uintptr_t)mem, (uintptr_t)mem + size);
    munmap(mem, size);
}
static int conf_pool_create(conf_pool_t *p, size_t size, const char *why) {
    memset(p, 0, sizeof *p);
    p->size = size;
    p->anon = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p->anon == MAP_FAILED) { p->anon = NULL; return 0; }
    p->base = p->anon;
    gpb_pool_add(p->base, size);
    gpb_pool_need(p->base, size, why);
    p->placed = vka_addr((uintptr_t)p->base, size, NULL, NULL, NULL);
    if (!p->placed) {
        gpb_pool_del(p->base, size);
        conf_unmap(p->anon, size);
        p->anon = NULL;
        p->base = vka_mem_mapped(size);
        if (!p->base) return 0;
        p->mapped = 1;
        gpb_pool_add(p->base, size);
    }
    return 1;
}

static void conf_pool_destroy(conf_pool_t *p) {
    if (p->base) gpb_pool_del(p->base, p->size);
    if (!p->mapped && p->anon) conf_unmap(p->anon, p->size);
    memset(p, 0, sizeof *p);
}

static void conf_make_tex2d(tex_t *t, uint8_t *mem, uint32_t w, uint32_t h, int format, uint32_t flags, uint32_t stride) {
    memset(t, 0, sizeof *t);
    t->magic = MAGIC('T', 'E', 'X', 0);
    t->d.target = NVN_TEXTURE_TARGET_2D;
    t->d.format = format;
    t->d.flags = flags;
    t->d.stride = stride;
    t->d.width = w;
    t->d.height = h;
    t->d.depth = 1;
    t->d.levels = 1;
    nvn_tex_layout(&t->d, 0, &t->L);
    t->mem = mem;
    t->serial = nvn_new_serial();
    gpb_tex_init(t);
}

// Shared shader library (built once per process for draw/compute scenarios)
#define CK_VS 0x5e1f7e5700000001ull
#define CK_FS 0x5e1f7e5700000002ull
#define CK_CS 0x5e1f7e5700000003ull
static const float CONF_TINT[4] = {1.0f, 0.0f, 1.0f, 1.0f};
static uint32_t rgba8_of(const float c[4]) {
    uint32_t v = 0;
    for (int i = 0; i < 4; i++) v |= (uint32_t)(c[i] * 255.0f + 0.5f) << (8 * i);
    return v;
}

static int conf_ensure_progs(prog_t *gp_out, prog_t *cp_out, char *err, size_t errn) {
    static uint8_t *limg;
    static size_t lsz;
    static vka_shlib L;
    static int lib_ok = -1;
    if (lib_ok < 0) {
        enum { NE = 3, NB = 6, NM = 3 };
        size_t eo = DMSH_VK_HEADER_SIZE, bo = eo + NE * DMSH_VK_ENTRY_SIZE, mo = bo + NB * DMSH_VK_BIND_SIZE;
        size_t blo = (mo + NM * DMSH_VK_MOD_SIZE + 15) & ~(size_t)15;
        size_t m0 = 0, m1 = (m0 + sizeof SPV_TRI_VERT + 15) & ~(size_t)15;
        size_t m2 = (m1 + sizeof SPV_TRI_FRAG + 15) & ~(size_t)15, c1 = (m2 + sizeof SPV_FILL_COMP + 15) & ~(size_t)15;
        size_t blob = c1 + 16;
        lsz = blo + blob;
        limg = calloc(1, lsz);
        if (!limg) { snprintf(err, errn, "oom"); return 0; }
        dmsh_vk_header *h = (dmsh_vk_header *)limg;
        h->magic = DMSH_VK_LIB_MAGIC; h->version = DMSH_VK_LIB_VERSION;
        memcpy(h->chain, DMSH_CHAIN, strlen(DMSH_CHAIN));
        memcpy(h->vk_chain, DMSH_VK_CHAIN, strlen(DMSH_VK_CHAIN));
        memcpy(h->game, "conform", 7); memcpy(h->inputs, "conform", 7);
        h->entry_count = NE; h->entry_off = (uint32_t)eo;
        h->bind_count = NB; h->bind_off = (uint32_t)bo;
        h->mod_count = NM; h->mod_off = (uint32_t)mo;
        h->blob_off = blo; h->blob_size = blob;
        dmsh_vk_entry *e = (dmsh_vk_entry *)(limg + eo);
        e[0] = (dmsh_vk_entry){.key = CK_VS, .stage = DMSH_VK_STAGE_VS, .mod_count = 1, .mod = 0, .bind = 0, .bind_count = 1, .flags = DMSH_VK_F_GL_DEPTH, .vin_mask = 3};
        e[1] = (dmsh_vk_entry){.key = CK_FS, .stage = DMSH_VK_STAGE_FS, .mod_count = 1, .mod = 1, .bind = 1, .bind_count = 3, .fout_mask = 1, .flags = DMSH_VK_F_ALPHA_TEST, .c1_off = (uint32_t)c1, .c1_len = 16};
        e[2] = (dmsh_vk_entry){.key = CK_CS, .stage = DMSH_VK_STAGE_CS, .mod_count = 1, .mod = 2, .bind = 4, .bind_count = 2, .local = {64, 1, 1}};
        dmsh_vk_bind *b = (dmsh_vk_bind *)(limg + bo);
        b[0] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_CBUF, .desc = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .binding = 0, .count = 1, .reg = 0, .soff = 0xFFFF};
        b[1] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_TEX, .desc = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, .binding = DMSH_VK_STAGE_FS * DMSH_VK_STAGE_BINDINGS, .count = 1, .reg = 0,
                              .skind = DMSH_VK_KIND_SAMP_TEX, .sreg = 0, .dim = 1, .soff = 0};
        b[2] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_C1, .desc = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .binding = DMSH_VK_STAGE_FS * DMSH_VK_STAGE_BINDINGS + 1, .count = 1, .reg = -1, .soff = 0xFFFF};
        b[3] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_SUPPORT, .desc = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .binding = DMSH_VK_STAGE_FS * DMSH_VK_STAGE_BINDINGS + 2, .count = 1, .reg = -1, .soff = 0xFFFF};
        b[4] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_DRVCB, .desc = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .binding = 1, .count = 1, .reg = 0, .soff = 0xFFFF};
        b[5] = (dmsh_vk_bind){.kind = DMSH_VK_KIND_SBUF, .desc = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .binding = 0, .count = 1, .reg = 0, .flags = DMSH_VK_BF_RW, .soff = 0xFFFF};
        dmsh_vk_module *m = (dmsh_vk_module *)(limg + mo);
        m[0] = (dmsh_vk_module){(uint32_t)m0, sizeof SPV_TRI_VERT, sizeof SPV_TRI_VERT, DMSH_VK_MOD_BASE, DMSH_VK_CODEC_RAW, 0};
        m[1] = (dmsh_vk_module){(uint32_t)m1, sizeof SPV_TRI_FRAG, sizeof SPV_TRI_FRAG, DMSH_VK_MOD_BASE, DMSH_VK_CODEC_RAW, 0};
        m[2] = (dmsh_vk_module){(uint32_t)m2, sizeof SPV_FILL_COMP, sizeof SPV_FILL_COMP, DMSH_VK_MOD_BASE, DMSH_VK_CODEC_RAW, 0};
        memcpy(limg + blo + m0, SPV_TRI_VERT, sizeof SPV_TRI_VERT);
        memcpy(limg + blo + m1, SPV_TRI_FRAG, sizeof SPV_TRI_FRAG);
        memcpy(limg + blo + m2, SPV_FILL_COMP, sizeof SPV_FILL_COMP);
        memcpy(limg + blo + c1, CONF_TINT, sizeof CONF_TINT);
        lib_ok = vka_shlib_check(&L, limg, lsz, DMSH_CHAIN, DMSH_VK_CHAIN, NULL, NULL, err, errn);
    }
    if (!lib_ok) return 0;
    vka_progsh gps = {0}, cps = {0};
    gps.sh[0] = vka_shader_make(&L, CK_VS);
    gps.sh[1] = vka_shader_make(&L, CK_FS);
    cps.sh[5] = vka_shader_make(&L, CK_CS);
    if (!gps.sh[0] || !gps.sh[1] || !cps.sh[5]) {
        snprintf(err, errn, "vka_shader_make failed");
        return 0;
    }
    memset(gp_out, 0, sizeof *gp_out);
    memset(cp_out, 0, sizeof *cp_out);
    gp_out->magic = cp_out->magic = MAGIC('P', 'R', 'O', 'G');
    gp_out->nstage = 2; cp_out->nstage = 1;
    gp_out->serial = nvn_new_serial(); cp_out->serial = nvn_new_serial();
    vka_prog_put(gp_out->serial, &gps);
    vka_prog_put(cp_out->serial, &cps);
    return 1;
}

static uint8_t *rec_tri_draw_state(uint8_t *p, const uint8_t *end, prog_t *gp, const void *vbuf, const void *ubo, int tex_id, int samp_id, uint32_t w, uint32_t h) {
    p_bind_program bp = {gp, 0x3};
    p_bind_state cs_ = {0}; cs_.kind = 1;
    color_st col = {0, NVN_LOGIC_OP_COPY, NVN_ALPHA_FUNC_GREATER};
    memcpy(cs_.bytes, &col, sizeof col);
    p_alpha_ref ar = {0.5f};
    p_bind_vattr va = {0}; va.first = 0; va.n = 2;
    va_st a0 = {0x16 /* RG32F */, 0, 0}, a1 = {0x16, 8, 0};
    memcpy(&va.st[0], &a0, 4); memcpy(&va.st[1], &a1, 4);
    p_bind_vstream vs = {0}; vs.first = 0; vs.n = 1; vs.st[0] = (vs_st){16, 0};
    p_bind_vbuf vb = {0}; vb.first = 0; vb.n = 1; vb.r[0] = (NVNbufferRange){(uintptr_t)vbuf, 48};
    p_bind_buf ub = {0, 0, (uintptr_t)ubo, 256};
    p_bind_handles th = {0}; th.stage = 1; th.first = 0; th.n = 1; th.h[0] = (uint64_t)tex_id | ((uint64_t)samp_id << 20);
    p_viewports vp = {0}; vp.first = 0; vp.n = 1; vp.v[0][2] = (float)w; vp.v[0][3] = (float)h; vp.v[0][5] = 1.0f;
    p_draw dr = {0}; dr.prim = NVN_DRAW_PRIMITIVE_TRIANGLES; dr.count = 3; dr.instances = 1;
    p = conf_rec(p, end, OP_BIND_PROGRAM, &bp, sizeof bp);
    p = conf_rec(p, end, OP_BIND_VATTR, &va, sizeof va);
    p = conf_rec(p, end, OP_BIND_VSTREAM, &vs, sizeof vs);
    p = conf_rec(p, end, OP_BIND_VBUF, &vb, sizeof vb);
    p = conf_rec(p, end, OP_BIND_STATE, &cs_, 4 + sizeof col);
    p = conf_rec(p, end, OP_ALPHA_REF, &ar, sizeof ar);
    p = conf_rec(p, end, OP_BIND_UBO, &ub, sizeof ub);
    p = conf_rec(p, end, OP_BIND_TEX, &th, sizeof th);
    p = conf_rec(p, end, OP_VIEWPORTS, &vp, sizeof vp);
    p = conf_rec(p, end, OP_DRAW, &dr, sizeof dr);
    return p;
}

static char g_hal_json[131072];
static int g_hal_rc = -1;
static int g_conf_force_shadow = 0;
static int g_conf_force_bcn_fallback = 0;
static int g_conf_force_no_null_desc = 0;

// ---------- Scenarios ----------

// One representative per BC family, with the expected mask independent of the HAL implementation.
static const struct { int nvn; uint8_t bit; } k_bcn_bits[] = {
    {0x42, 0x01u}, {0x43, 0x02u}, {0x44, 0x04u},
    {0x49, 0x08u}, {0x4B, 0x10u}, {0x50, 0x20u}, {0x4D, 0x40u},
};
enum { BCN_FAMILY_COUNT = sizeof k_bcn_bits / sizeof *k_bcn_bits };

static conf_status_t run_hal_probe(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (g_hal_rc < 0) g_hal_rc = nxhost_vk_hal_probe(g_hal_json, sizeof g_hal_json);
    if (g_hal_rc != 0) {
        char err[160] = "probe failed";
        pn_vkb_conf_text(g_hal_json, "error", err, sizeof err);
        snprintf(out->detail, sizeof out->detail, "hal.probe error (%d): %s", g_hal_rc, err);
        return CONF_FAIL;
    }
    char backend[64] = "?", mem[64] = "?";
    pn_vkb_conf_text(g_hal_json, "selected_backend", backend, sizeof backend);
    pn_vkb_conf_text(g_hal_json, "memory_strategy", mem, sizeof mem);
    snprintf(out->detail, sizeof out->detail, "backend=%s memory_strategy=%s (before the device's own memory probes: hal.adaptive has the one in use)", backend, mem);
    return CONF_PASS;
}

static int ensure_vka(conf_res_t *out);

static conf_status_t run_hal_adaptive(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;

    const vka_hal_info_t *hal = vka_hal_get();
    if (!hal || !hal->inited) {
        snprintf(out->detail, sizeof out->detail, "vka_hal_get() not initialized after vka_init()");
        return CONF_FAIL;
    }

    uint8_t tier = vka_hal_device_tier();
    const char *tier_name = (tier == VKA_TIER_LOW_MEM) ? "low"
                          : (tier == VKA_TIER_MID_RANGE) ? "mid"
                          : (tier == VKA_TIER_HIGH_END) ? "high" : "unknown";
    if (tier != hal->device_tier || tier > VKA_TIER_HIGH_END ||
        hal->tex_cache_budget_mb == 0u || hal->staging_budget_mb == 0u ||
        hal->packer_recommended_workers == 0u || hal->packer_mem_budget_mb == 0u) {
        snprintf(out->detail, sizeof out->detail,
                 "invalid HAL tier/budgets: tier=%u/%u tex=%u stg=%u workers=%u pmem=%u",
                 (unsigned)tier, (unsigned)hal->device_tier,
                 hal->tex_cache_budget_mb, hal->staging_budget_mb,
                 hal->packer_recommended_workers, hal->packer_mem_budget_mb);
        return CONF_FAIL;
    }

    uint8_t mask = vka_hal_bcn_mask();
    if (mask != hal->bcn_native_mask || (g_conf_force_bcn_fallback && mask != 0u) ||
        vka_hal_bcn_fallback() != (mask != VKA_BCN_MASK_ALL) ||
        vka_hal_bcn_native() != (mask != 0u)) {
        snprintf(out->detail, sizeof out->detail,
                 "bcn_mask mismatch: mask=0x%02x info=0x%02x force_fb=%d fb=%d nat=%d",
                 (unsigned)mask, (unsigned)hal->bcn_native_mask, g_conf_force_bcn_fallback,
                 vka_hal_bcn_fallback(), vka_hal_bcn_native());
        return CONF_FAIL;
    }
    for (size_t i = 0; i < BCN_FAMILY_COUNT; i++) {
        int expect_fb = ((mask & k_bcn_bits[i].bit) == 0u) ? 1 : 0;
        if (vka_hal_bcn_needs_fallback(k_bcn_bits[i].nvn) != expect_fb) {
            snprintf(out->detail, sizeof out->detail,
                     "per-format BCn mismatch: nvn=0x%02x mask=0x%02x expect_fb=%d",
                     k_bcn_bits[i].nvn, (unsigned)mask, expect_fb);
            return CONF_FAIL;
        }
    }
    if (vka_hal_bcn_needs_fallback(NVN_FORMAT_RGBA8) != 0) {
        snprintf(out->detail, sizeof out->detail, "non-BCn format flagged for BCn fallback");
        return CONF_FAIL;
    }

    uint32_t base_flow = hal->recommended_flow_pct ? hal->recommended_flow_pct : 60u;
    if (base_flow > 100u) base_flow = 100u;
    vka_adapt_state_t st;
    vka_hal_adapt_init(&st, base_flow);

    // Step 1: Cool + Normal
    vka_adapt_sample_t s1 = {420, 0, 3500u, 8000u, 166u, 166u};
    vka_adapt_advice_t a1 = {0};
    if (!vka_hal_adapt_step(&st, &s1, &a1) ||
        a1.thermal_level != VKA_THERMAL_COOL || a1.mem_pressure != VKA_MEM_PRESSURE_NORMAL ||
        a1.pause_lsfg != 0 || a1.lsfg_flow_pct != base_flow || a1.staging_burst_pct != 100u) {
        snprintf(out->detail, sizeof out->detail,
                 "adapt step1 cool failed: th=%u mem=%u pause=%d flow=%u stg=%u",
                 (unsigned)a1.thermal_level, (unsigned)a1.mem_pressure,
                 a1.pause_lsfg, a1.lsfg_flow_pct, a1.staging_burst_pct);
        return CONF_FAIL;
    }

    // Step 2: Warm (85% flow, <= 75% staging burst)
    vka_adapt_sample_t s2 = {660, 1, 3500u, 8000u, 166u, 166u};
    vka_adapt_advice_t a2 = {0};
    if (!vka_hal_adapt_step(&st, &s2, &a2) ||
        a2.thermal_level != VKA_THERMAL_WARM || a2.lsfg_flow_pct >= base_flow ||
        a2.staging_burst_pct > 75u) {
        snprintf(out->detail, sizeof out->detail,
                 "adapt step2 warm failed: th=%u flow=%u(base=%u) stg=%u",
                 (unsigned)a2.thermal_level, a2.lsfg_flow_pct, base_flow, a2.staging_burst_pct);
        return CONF_FAIL;
    }

    // Step 3: Hot + MemTight
    vka_adapt_sample_t s3 = {760, 3, 1000u, 8000u, 200u, 166u};   // (an 8 GB phone: Tight under 1280 MiB, Critical under 800)
    vka_adapt_advice_t a3 = {0};
    if (!vka_hal_adapt_step(&st, &s3, &a3) ||
        a3.thermal_level != VKA_THERMAL_HOT || a3.mem_pressure != VKA_MEM_PRESSURE_TIGHT ||
        a3.lsfg_flow_pct >= a2.lsfg_flow_pct || a3.cache_trim_level < 1u) {
        snprintf(out->detail, sizeof out->detail,
                 "adapt step3 hot+tight failed: th=%u mem=%u flow=%u(warm=%u) trim=%u",
                 (unsigned)a3.thermal_level, (unsigned)a3.mem_pressure,
                 a3.lsfg_flow_pct, a2.lsfg_flow_pct, (unsigned)a3.cache_trim_level);
        return CONF_FAIL;
    }

    // Step 4: Critical
    vka_adapt_sample_t s4 = {860, 4, 300u, 8000u, 250u, 166u};
    vka_adapt_advice_t a4 = {0};
    if (!vka_hal_adapt_step(&st, &s4, &a4) ||
        a4.thermal_level != VKA_THERMAL_CRITICAL || a4.mem_pressure != VKA_MEM_PRESSURE_CRITICAL ||
        a4.pause_lsfg == 0 || a4.gpu_floor_cap_pct != 0u) {
        snprintf(out->detail, sizeof out->detail,
                 "adapt step4 critical failed: th=%u mem=%u pause=%d cap=%u",
                 (unsigned)a4.thermal_level, (unsigned)a4.mem_pressure,
                 a4.pause_lsfg, a4.gpu_floor_cap_pct);
        return CONF_FAIL;
    }

    // Step 5: Hysteresis hold (82.5C > 85.0C - 4.0C = 81.0C; single tick cannot drop Critical)
    vka_adapt_sample_t s5 = {825, 0, 2000u, 8000u, 166u, 166u};
    vka_adapt_advice_t a5 = {0};
    if (!vka_hal_adapt_step(&st, &s5, &a5) || a5.thermal_level != VKA_THERMAL_CRITICAL) {
        snprintf(out->detail, sizeof out->detail,
                 "adapt step5 hysteresis hold failed: th=%u (expected critical)",
                 (unsigned)a5.thermal_level);
        return CONF_FAIL;
    }

    // Step 6: 3 cool-down ticks must step down cleanly from Critical
    vka_adapt_sample_t s6 = {420, 0, 4000u, 8000u, 166u, 166u};
    vka_adapt_advice_t a6 = {0};
    for (int t = 0; t < 3; t++) {
        if (!vka_hal_adapt_step(&st, &s6, &a6)) {
            snprintf(out->detail, sizeof out->detail, "adapt step6 tick %d failed", t);
            return CONF_FAIL;
        }
    }
    if (a6.thermal_level >= VKA_THERMAL_CRITICAL || a6.mem_pressure >= VKA_MEM_PRESSURE_CRITICAL) {
        snprintf(out->detail, sizeof out->detail,
                 "adapt step6 cooldown failed: th=%u mem=%u",
                 (unsigned)a6.thermal_level, (unsigned)a6.mem_pressure);
        return CONF_FAIL;
    }

    snprintf(out->path, sizeof out->path, "native");
    out->simulated = 0;
    snprintf(out->detail, sizeof out->detail,
             "memory=%s tier=%s bcn_mask=0x%02x quirks=%#x tex_cache=%uMB staging=%uMB workers=%u flow=%u->%u->%u->pause(ok) timeline_timeout=%d",
             vka_hal_mem_name(), tier_name, (unsigned)mask, hal->quirks, hal->tex_cache_budget_mb,
             hal->staging_budget_mb, hal->packer_recommended_workers, a1.lsfg_flow_pct, a2.lsfg_flow_pct, a3.lsfg_flow_pct,
             pn_hal_timeline_timeout_answer(V.dev, (void *)vk.vkCreateSemaphore, (void *)vk.vkDestroySemaphore));
    return CONF_PASS;
}

static int ensure_vka(conf_res_t *out) {
    if (vka_init()) return 1;
    snprintf(out->detail, sizeof out->detail, "vka_init() unavailable on this Vulkan tier/driver");
    return 0;
}

// The replay as a game's submissions reach it, for the checks of crates/rt-vk-backend src/diag/conf_submit.rs
static uint64_t conf_submit(uint64_t queue, const uint8_t *list) {
    gpb_queue_activate(queue);
    gpb_sub_begin(); gpb_exec(list);
    return gpb_sub_commit();
}
static bool conf_wait(uint64_t fence, uint64_t ns) { return gpb_wait(fence, ns) != 0; }
extern PnQueueSched g_qs;   // vka_worker.c
static PnVkbConfHost conf_host(void) {
    return (PnVkbConfHost){conf_submit, conf_wait, vka_fence_queued, vka_done, gpb_event_cpu_signal, &g_qs, {nvn_new_serial(), nvn_new_serial(), nvn_new_serial()}};
}
static void conf_host_end(const PnVkbConfHost *h) { for (int i = 0; i < 3; i++) gpb_queue_forget(h->queues[i]); }

static conf_status_t run_mem_alias(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    conf_pool_t pool;
    const size_t sz = 16u << 20;
    if (!conf_pool_create(&pool, sz, "conformance mem.alias")) {
        snprintf(out->detail, sizeof out->detail, "cannot allocate or map 16 MiB guest pool");
        return CONF_FAIL;
    }
    if ((V.placed || V.fd_alias) && !pool.placed) {
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "driver reported placed/fd_alias but vka_addr failed");
        return CONF_FAIL;
    }
    PnVkbConfHost host = conf_host();
    uint32_t said = pn_vkb_conf_alias(&host, pool.base);
    int ok1 = (said & PN_CONF_ALIAS_DONE1) != 0, match1 = (said & PN_CONF_ALIAS_RIGHT1) != 0;
    int ok2 = (said & PN_CONF_ALIAS_DONE2) != 0, match2 = (said & PN_CONF_ALIAS_RIGHT2) != 0;
    out->pass1_ok = match1;
    out->pass2_ok = match2;
    out->metrics_mask |= CM_PASS1_OK | CM_PASS2_OK;

    const char *mode = vka_shadow_on() ? "shadow_pool" : V.placed ? "placed" : V.fd_alias ? "fd_alias" : "mapped_fallback";
    conf_host_end(&host);
    conf_pool_destroy(&pool);
    if (!match1 || !match2) {
        snprintf(out->detail, sizeof out->detail, "mode=%s ok1=%d m1=%d ok2=%d m2=%d", mode, ok1, match1, ok2, match2);
        return CONF_FAIL;
    }
    snprintf(out->detail, sizeof out->detail, "mode=%s 4 KiB CPU<->GPU alias & clear verified", mode);
    return CONF_PASS;
}

static void leak_cycle(uint8_t *mem, size_t sz, const char *place) {
    gpb_pool_add(mem, sz);
    if (place) gpb_pool_need(mem, sz, place);
    tex_t tx; conf_make_tex2d(&tx, mem, 64, 64, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_LINEAR, 256);
    gpb_tex_release(&tx);
    gpb_pool_del(mem, sz);
}
static conf_status_t run_mem_leak_10k(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    const size_t sz = 64u << 10;
    uint8_t *mem = mmap(NULL, sz, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (mem == MAP_FAILED) {
        snprintf(out->detail, sizeof out->detail, "mmap failed");
        return CONF_FAIL;
    }
    // Warmup 200 cycles so one-time internal buffers/tables settle
    for (int i = 0; i < 200; i++) leak_cycle(mem, sz, i & 63 ? NULL : "mem.leak_10k warmup");
    gpb_finish();
    // The warmup's last finish can leave the driver paging its code in (Mali-G615: 11.7 MiB of libGLES_mali.so, racing the snapshot below): wait for file RSS to hold within 64 KiB for 200 ms, at most 1.5 s
    for (int i = 0, calm = 0; i < 60 && calm < 8; i++) { double f0 = 0.0, f1 = 0.0; conf_rss_breakdown_mb(NULL, &f0, NULL); struct timespec ts = {0, 25000000L}; nanosleep(&ts, NULL); conf_rss_breakdown_mb(NULL, &f1, NULL); calm = (f1 - f0 < 0.0625 && f0 - f1 < 0.0625) ? calm + 1 : 0; }

    uint64_t placed0 = vka_mem_placed_bytes(NULL);
    double rss0 = conf_rss_mb();
    double anon0 = 0.0, file0 = 0.0, shmem0 = 0.0;
    conf_rss_breakdown_mb(&anon0, &file0, &shmem0);
    uint64_t um_n0 = 0, um_kept0 = 0;
    vka_mem_unmap_stats(&um_n0, &um_kept0);

    enum { LEAK_CYCLES = 10000 };
    for (int i = 0; i < LEAK_CYCLES; i++) {
        leak_cycle(mem, sz, i & 127 ? NULL : "mem.leak_10k");
        if ((i % 1000) == 999) gpb_finish();
    }
    gpb_finish();
    uint64_t placed1 = vka_mem_placed_bytes(NULL);
    conf_unmap(mem, sz);

    double rss1 = conf_rss_mb();
    double anon1 = 0.0, file1 = 0.0, shmem1 = 0.0;
    conf_rss_breakdown_mb(&anon1, &file1, &shmem1);
    uint64_t um_n1 = 0, um_kept1 = 0;
    vka_mem_unmap_stats(&um_n1, &um_kept1);
    double drift = rss1 - rss0;
    double d_anon = anon1 - anon0, d_file = file1 - file0, d_shmem = shmem1 - shmem0;
    uint64_t d_um_n = um_n1 >= um_n0 ? um_n1 - um_n0 : 0;
    uint64_t d_um_kept = um_kept1 >= um_kept0 ? um_kept1 - um_kept0 : 0;
    out->rss_delta_mb = drift;
    out->cycles = LEAK_CYCLES;
    out->placed_delta_b = (long long)placed1 - (long long)placed0;
    out->metrics_mask |= CM_CYCLES | CM_RSS_DELTA_MB | CM_PLACED_DELTA_B;
    int placed_leaked = placed1 > placed0;
    int64_t placed_delta = (int64_t)placed1 - (int64_t)placed0;
    snprintf(out->detail, sizeof out->detail,
             "10,000 cycles rss_delta=%.2f MiB (anon=%.2f file=%.2f shmem=%.2f) placed_delta=%lld B um_kept=%llu/%llu",
             drift, d_anon, d_file, d_shmem,
             (long long)placed_delta,
             (unsigned long long)d_um_kept, (unsigned long long)d_um_n);
    if (placed_leaked || drift > 4.0) {
        return CONF_FAIL;
    }
    return CONF_PASS;
}

static conf_status_t run_tex_rgba_bcn(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    char err[200] = "";
    prog_t gp, cp;
    if (!conf_ensure_progs(&gp, &cp, err, sizeof err)) {
        snprintf(out->detail, sizeof out->detail, "shader lib error: %s", err);
        return CONF_FAIL;
    }
    conf_pool_t pool;
    const size_t sz = 16u << 20;
    if (!conf_pool_create(&pool, sz, "conformance tex.rgba_bcn")) {
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        snprintf(out->detail, sizeof out->detail, "pool alloc failed");
        return CONF_FAIL;
    }
    vka_draw_force(1);

    uint8_t *rt_mem = pool.base;
    uint8_t *rgba_mem = pool.base + (2u << 20);
    uint8_t *bc1_mem = pool.base + (4u << 20);
    uint8_t *vbuf = pool.base + (6u << 20);
    uint8_t *ubo = pool.base + (7u << 20);
    uint8_t *rb = pool.base + (8u << 20);

    // 1. RGBA8 checkerboard 64x64 + textured triangle into 64x64 RT
    tex_t rt; conf_make_tex2d(&rt, rt_mem, 64, 64, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_COMPRESSIBLE, 0);
    for (int y = 0; y < 64; y++) for (int x = 0; x < 64; x++) {
        uint32_t v = ((x >> 3) + (y >> 3)) & 1 ? 0x00000000u : 0xffffffffu;
        memcpy(rgba_mem + 4 * (64 * y + x), &v, 4);
    }
    tex_t ct; conf_make_tex2d(&ct, rgba_mem, 64, 64, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_LINEAR, 256);
    gpb_tex_cpu_written(&ct);
    gpb_reg_tex(400, &ct, NULL);
    samp_par sp = {0};
    sp.minf = NVN_MIN_FILTER_LINEAR; sp.magf = NVN_MAG_FILTER_LINEAR;
    sp.ws = sp.wt = sp.wr = NVN_WRAP_MODE_REPEAT; sp.lod_max = 1000; sp.aniso = 1;
    gpb_reg_samp(6, &sp);
    if (!vka_samp_id_rec(6, VK_FORMAT_R8G8B8A8_UNORM)) {
        vka_draw_force(0);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "sampler registration failed");
        return CONF_FAIL;
    }

    static const float tri[3][2] = {{-0.9f, -0.9f}, {0.9f, -0.9f}, {0.0f, 0.9f}};
    for (int i = 0; i < 3; i++) {
        float v[4] = {tri[i][0], tri[i][1], tri[i][0] * 0.5f + 0.8125f, tri[i][1] * 0.5f + 0.8125f};
        memcpy(vbuf + 16 * i, v, 16);
    }
    float u[8] = {1.0f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.0f, 0.0f};
    memcpy(ubo, u, sizeof u);

    uint8_t cmd[4096];
    const uint8_t *cmd_end = cmd + sizeof cmd;
    p_set_rt srt = {0}; srt.n = 1; srt.color[0] = &rt;
    p_scissor all = {0, 0, 1 << 16, 1 << 16};
    p_clear_color cc = {0, 0xf, {0.1f, 0.2f, 0.3f, 1.0f}};
    p_copy_b2t r_bg = {0}; r_bg.src = (uintptr_t)rb; r_bg.tex = &rt; r_bg.r = (NVNcopyRegion){2, 2, 0, 1, 1, 1};
    p_copy_b2t r_tri = r_bg; r_tri.src = (uintptr_t)rb + 16; r_tri.r.xoffset = 32; r_tri.r.yoffset = 32;

    uint8_t *p = cmd;
    p = conf_rec(p, cmd_end, OP_SET_RT, &srt, sizeof srt);
    p = conf_rec(p, cmd_end, OP_SCISSOR, &all, sizeof all);
    p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cc, sizeof cc);
    p = rec_tri_draw_state(p, cmd_end, &gp, vbuf, ubo, 400, 6, 64, 64);
    p = conf_rec(p, cmd_end, OP_COPY_T2B, &r_bg, sizeof r_bg);
    p = conf_rec(p, cmd_end, OP_COPY_T2B, &r_tri, sizeof r_tri);
    p = conf_rec(p, cmd_end, OP_END, NULL, 0);
    if (!p) {
        vka_draw_force(0);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "command buffer overflow");
        return CONF_FAIL;
    }

    uint64_t q = nvn_new_serial();
    gpb_queue_activate(q);
    gpb_sub_begin(); gpb_exec(cmd);
    uint64_t f1 = gpb_sub_commit();
    int ok = gpb_wait(f1, 2000000000ull);
    uint32_t px_bg = 0, px_tri = 0;
    memcpy(&px_bg, rb, 4);
    memcpy(&px_tri, rb + 16, 4);
    uint32_t want_bg = rgba8_of(cc.rgba), want_tri = rgba8_of(CONF_TINT);
    int32_t bg_diff = 0, tri_diff = 0;
    int rgba8_ok = ok && pn_gfx_clear_readback_check(px_bg, px_tri, want_bg, want_tri, 1, &bg_diff, &tri_diff);
    out->rgba8_ok = rgba8_ok ? 1 : 0;
    out->metrics_mask |= CM_RGBA8_OK;
    if (!rgba8_ok) {
        vka_draw_force(0);
        gpb_queue_forget(q);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "rgba8 failed: ok=%d bg=%08x(want %08x) tri=%08x(want %08x)", ok, px_bg, want_bg, px_tri, want_tri);
        return CONF_FAIL;
    }

    // 2. BC1-BC7 capability & BC1 draw+readback check
    int bcn_ok = 0, bcn_native_cnt = 0;
    vka_fmt fmt_tmp;
    for (size_t i = 0; i < BCN_FAMILY_COUNT; i++) {
        if (vka_fmt_of(k_bcn_bits[i].nvn, &fmt_tmp)) {
            bcn_ok++;
            if (!vka_hal_bcn_needs_fallback(k_bcn_bits[i].nvn)) bcn_native_cnt++;
        }
    }
    out->bcn_native_count = bcn_native_cnt;
    out->bcn_sw_fallback = vka_hal_bcn_fallback() ? 1 : 0;
    out->metrics_mask |= CM_BCN_NATIVE_COUNT | CM_BCN_SW_FALLBACK;
    int bc1_ok = vka_fmt_of(0x42, &fmt_tmp);
    int bc1_native = bc1_ok && !vka_hal_bcn_needs_fallback(0x42);
    if (bcn_ok == 0 || !bc1_ok || (bcn_ok < BCN_FAMILY_COUNT && !bc1_native)) {
        vka_draw_force(0);
        gpb_queue_forget(q);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "rgba8 passed; BC1-BC7 unsupported natively (%d/%d)", bcn_ok, BCN_FAMILY_COUNT);
        return CONF_SKIP;
    }

    // Fill 16x16 BC1_RGBA (4x4 blocks = 16 blocks * 8 bytes = 128 bytes) with solid white (c0=0xFFFF, c1=0xFFFF, idx=0)
    for (int blk = 0; blk < 16; blk++) {
        uint8_t *bp = bc1_mem + blk * 8;
        bp[0] = 0xFF; bp[1] = 0xFF; bp[2] = 0xFF; bp[3] = 0xFF;
        bp[4] = 0x00; bp[5] = 0x00; bp[6] = 0x00; bp[7] = 0x00;
    }
    tex_t bc1; conf_make_tex2d(&bc1, bc1_mem, 16, 16, 0x42 /* BC1_RGBA_UNORM */, NVN_TEXTURE_FLAGS_LINEAR, 0);
    gpb_tex_cpu_written(&bc1);
    gpb_reg_tex(401, &bc1, NULL);

    p = cmd;
    p = conf_rec(p, cmd_end, OP_SET_RT, &srt, sizeof srt);
    p = conf_rec(p, cmd_end, OP_SCISSOR, &all, sizeof all);
    p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cc, sizeof cc);
    p = rec_tri_draw_state(p, cmd_end, &gp, vbuf, ubo, 401, 6, 64, 64);
    p = conf_rec(p, cmd_end, OP_COPY_T2B, &r_tri, sizeof r_tri);
    p = conf_rec(p, cmd_end, OP_END, NULL, 0);
    if (!p) {
        vka_draw_force(0);
        gpb_queue_forget(q);
        gpb_tex_release(&bc1); gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "command buffer overflow");
        return CONF_FAIL;
    }
    gpb_sub_begin(); gpb_exec(cmd);
    uint64_t f2 = gpb_sub_commit();
    ok = gpb_wait(f2, 2000000000ull);
    uint32_t px_bc1 = 0;
    memcpy(&px_bc1, rb + 16, 4);
    int max_diff = 0;
    for (int ch = 0; ch < 4; ch++) {
        int d = abs((int)((px_bc1 >> (8 * ch)) & 0xff) - (int)((want_tri >> (8 * ch)) & 0xff));
        if (d > max_diff) max_diff = d;
    }
    out->bc1_max_diff = max_diff;
    out->metrics_mask |= CM_BC1_MAX_DIFF;
    vka_draw_force(0);
    gpb_queue_forget(q);
    gpb_tex_release(&bc1); gpb_tex_release(&ct); gpb_tex_release(&rt);
    gpb_prog_release(&gp); gpb_prog_release(&cp);
    conf_pool_destroy(&pool);

    if (!ok || max_diff > 2) {
        snprintf(out->detail, sizeof out->detail, "rgba8 ok, BC1 draw failed (sw_fb=%d): ok=%d px=%08x want=%08x diff=%d",
                 vka_hal_bcn_fallback(), ok, px_bc1, want_tri, max_diff);
        return CONF_FAIL;
    }
    int hybrid = bcn_native_cnt > 0 && bcn_native_cnt < BCN_FAMILY_COUNT;
    snprintf(out->detail, sizeof out->detail, "rgba8 %s + BC1-BC7 %d/%d %s (bcn_mask=0x%02x sw_fallback=%d BC1 max_diff=%d/255)",
             (bg_diff == 0 && tri_diff == 0) ? "exact" : "+/-1lsb", hybrid ? bcn_native_cnt : BCN_FAMILY_COUNT, BCN_FAMILY_COUNT,
             hybrid ? "hybrid" : "supported", (unsigned)vka_hal_bcn_mask(), vka_hal_bcn_fallback(), max_diff);
    return CONF_PASS;
}

// tex.bcn_copy: buffer -> texture copies into block-linear BC1 / BC3 textures (the copy path, not the linear upload), each texture then drawn 1:1 through a NEAREST
// sampler and the drawn texels read back. On a device that decodes BCn in software (path bcn_transcode) this runs rt-vk-backend exec/copies.rs decoded: the blocks decoded on the CPU,
// with the game's row stride, a part of the level, a GPU copy into the source before it (recorded transfers) and a texture -> buffer copy into it (an opaque GPU write: the
// replay waits for it), and a 4x4 region into a 2x2 mip (clamped to the level). Natively the same copies go to Vulkan as blocks
static uint16_t bc_565(int r5, int b5) { return (uint16_t)((r5 << 11) | b5); }
static void bc1_fill(uint8_t *p, int nblk, uint16_t c0) {   // solid c0 blocks (c1 = 0 keeps 4-colour mode, every index 0)
    for (int i = 0; i < nblk; i++) { uint8_t *b = p + 8 * i; memset(b, 0, 8); b[0] = (uint8_t)c0; b[1] = (uint8_t)(c0 >> 8); }
}
static uint32_t bc_want(uint16_t c0) {   // the drawn texel: the decoded colour times CONF_TINT (green dropped), alpha 1
    int r5 = c0 >> 11, b5 = c0 & 31;
    return (uint32_t)((r5 << 3) | (r5 >> 2)) | ((uint32_t)((b5 << 3) | (b5 >> 2)) << 16) | 0xff000000u;
}
void nvn_pool_note(const void *pool);   // hle_nvn.c: the replay reads pools only through the live pool table
static void conf_make_tex2d_mips(tex_t *t, uint8_t *mem, pool_t *pool, uint32_t w, uint32_t h, int format, uint32_t levels) {
    memset(t, 0, sizeof *t);
    t->magic = MAGIC('T', 'E', 'X', 0);
    t->d.target = NVN_TEXTURE_TARGET_2D;
    t->d.format = format;
    t->d.width = w;
    t->d.height = h;
    t->d.depth = 1;
    t->d.levels = levels;
    nvn_tex_layout(&t->d, 0, &t->L);
    t->mem = mem;
    t->pool = pool;
    t->off = pool ? mem - pool->mem : 0;
    t->serial = nvn_new_serial();
    gpb_tex_init(t);
}
static conf_status_t run_tex_bcn_copy(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    vka_fmt f1, f3;
    if (!vka_fmt_of(0x42, &f1) || !vka_fmt_of(0x44, &f3)) { snprintf(out->detail, sizeof out->detail, "BC1/BC3 not available"); return CONF_SKIP; }
    int sw = f1.bw == 1;   // software-decoded BC1: the image is in an uncompressed stand-in format
    snprintf(out->path, sizeof out->path, "%s", sw ? "bcn_transcode" : "native");
    out->simulated = g_conf_force_bcn_fallback ? 1 : 0;
    char err[200] = "";
    prog_t gp, cp;
    if (!conf_ensure_progs(&gp, &cp, err, sizeof err)) { snprintf(out->detail, sizeof out->detail, "shader lib error: %s", err); return CONF_FAIL; }
    conf_pool_t pool;
    if (!conf_pool_create(&pool, 16u << 20, "conformance tex.bcn_copy")) {
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        snprintf(out->detail, sizeof out->detail, "pool alloc failed");
        return CONF_FAIL;
    }
    vka_draw_force(1);
    uint8_t *rt_mem = pool.base, *lin_mem = pool.base + (3u << 20), *src = pool.base + (4u << 20);
    uint8_t *vbuf = pool.base + (6u << 20), *ubo = pool.base + (7u << 20), *rb = pool.base + (8u << 20);
    uint8_t *srcA = src, *srcB = src + 0x1000, *srcC = src + 0x2000, *srcC2 = src + 0x3000, *srcD = src + 0x4000, *srcE = src + 0x5000, *srcF = src + 0x6000;
    const uint16_t RED = bc_565(31, 0), BLUE = bc_565(0, 31), MAG = bc_565(31, 31), HALF = bc_565(16, 31), MIP = bc_565(8, 31), PURP = bc_565(20, 10);

    tex_t rt; conf_make_tex2d(&rt, rt_mem, 64, 64, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_COMPRESSIBLE, 0);
    // The BCn textures lie in a memory pool object as a game's do (the frame replayer's way, vka_replay.c): the copy mirrors into storage only of a live, CPU-accessible pool
    static pool_t npool;
    npool = (pool_t){MAGIC('P', 'O', 'O', 'L'), NVN_MEMORY_POOL_FLAGS_CPU_UNCACHED | NVN_MEMORY_POOL_FLAGS_GPU_CACHED, pool.base, pool.size, NULL, 0};
    nvn_pool_note(&npool);
    tex_t t[5];
    for (int i = 0; i < 4; i++) conf_make_tex2d_mips(&t[i], pool.base + (1u << 20) + (uint32_t)i * (256u << 10), &npool, i == 3 ? 8 : 16, i == 3 ? 8 : 16, 0x42, i == 3 ? 3 : 1);
    conf_make_tex2d_mips(&t[4], pool.base + (2u << 20), &npool, 16, 16, 0x44, 1);
    // A linear RGBA8 texture whose bytes are BC1 blocks: copied into srcD by the GPU (texture -> buffer)
    bc1_fill(lin_mem, 32, HALF);
    tex_t lin; conf_make_tex2d(&lin, lin_mem, 64, 1, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_LINEAR, 256);
    gpb_tex_cpu_written(&lin);
    // A: 16x16 red with 64-byte rows (32 bytes of blocks, 32 of padding), then an 8x8 blue part at 4,4 tightly packed
    memset(srcA, 0xEE, 256); for (int y = 0; y < 4; y++) bc1_fill(srcA + 64 * y, 4, RED);
    bc1_fill(srcB, 4, BLUE);
    // B: srcC holds red on the CPU; a GPU copy puts magenta over it before the texture copy reads it
    bc1_fill(srcC, 16, RED); bc1_fill(srcC2, 16, MAG);
    // C: srcD holds red on the CPU; the texture -> buffer copy from lin writes it first
    bc1_fill(srcD, 16, RED);
    // D: one block into the 2x2 mip 2 of an 8x8 texture
    bc1_fill(srcE, 1, MIP);
    // E: BC3 16x16 with 80-byte rows (alpha 255, colour purple)
    memset(srcF, 0xEE, 320);
    for (int y = 0; y < 4; y++) for (int x = 0; x < 4; x++) { uint8_t *b = srcF + 80 * y + 16 * x; memset(b, 0, 16); b[0] = 255; b[1] = 255; bc1_fill(b + 8, 1, PURP); }

    for (int i = 0; i < 5; i++) gpb_reg_tex(404 + i, &t[i], NULL);
    samp_par sp = {0}; sp.minf = NVN_MIN_FILTER_NEAREST; sp.magf = NVN_MAG_FILTER_NEAREST; sp.ws = sp.wt = sp.wr = NVN_WRAP_MODE_CLAMP_TO_EDGE; sp.lod_max = 1000; sp.aniso = 1;
    samp_par sm = sp; sm.minf = NVN_MIN_FILTER_NEAREST_MIPMAP_NEAREST; sm.lod_min = sm.lod_max = 2.0f;
    gpb_reg_samp(9, &sp); gpb_reg_samp(10, &sm);
    conf_status_t st = CONF_FAIL;
    uint64_t q = 0;
    if (!vka_samp_id_rec(9, VK_FORMAT_R8G8B8A8_UNORM) || !vka_samp_id_rec(10, VK_FORMAT_R8G8B8A8_UNORM)) { snprintf(out->detail, sizeof out->detail, "sampler registration failed"); goto done; }
    // One triangle over the whole target: target pixel p samples texel p / 4 of a 16x16 texture (u = (p + 0.5) / 64)
    static const float tri[3][4] = {{-1.0f, -1.0f, 0.0f, 0.0f}, {3.0f, -1.0f, 2.0f, 0.0f}, {-1.0f, 3.0f, 0.0f, 2.0f}};
    memcpy(vbuf, tri, sizeof tri);
    float u[8] = {1.0f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.0f, 0.0f};
    memcpy(ubo, u, sizeof u);

    // The checks: texture, sampler, target pixel, expected colour. Texels 1,1 and 6,6 stay outside / inside the 4..11 part whichever way the target's rows run
    struct { int tex, samp, x, y; uint32_t want; const char *what; } ck[] = {
        {0, 9, 6, 6, 0, "row stride"}, {0, 9, 26, 26, 0, "part at 4,4"}, {0, 9, 54, 54, 0, "row stride (far corner)"},
        {1, 9, 30, 30, 0, "GPU-copied source"}, {2, 9, 30, 30, 0, "GPU-written source"}, {3, 10, 30, 30, 0, "4x4 into a 2x2 mip"}, {4, 9, 30, 30, 0, "BC3 row stride"},
    };
    ck[0].want = ck[2].want = bc_want(RED); ck[1].want = bc_want(BLUE); ck[3].want = bc_want(MAG); ck[4].want = bc_want(HALF); ck[5].want = bc_want(MIP); ck[6].want = bc_want(PURP);
    int nck = (int)(sizeof ck / sizeof *ck);
    if (!sw) nck--, memmove(&ck[5], &ck[6], sizeof ck[0]);   // (natively a 4x4 region into a 2x2 level is no valid Vulkan copy: the clamp is the software path's)

    uint8_t cmd[16384];
    const uint8_t *cmd_end = cmd + sizeof cmd;
    p_set_rt srt = {0}; srt.n = 1; srt.color[0] = &rt;
    p_scissor all = {0, 0, 1 << 16, 1 << 16};
    p_clear_color cc = {0, 0xf, {0.0f, 1.0f, 0.0f, 1.0f}};
    p_copy_stride row64 = {64, 0}, row80 = {80, 0}, row0 = {0, 0};
    p_copy_b2t c1 = {0}; c1.src = (uintptr_t)srcA; c1.tex = &t[0]; c1.r = (NVNcopyRegion){0, 0, 0, 16, 16, 1};
    p_copy_b2t c2 = c1; c2.src = (uintptr_t)srcB; c2.r = (NVNcopyRegion){4, 4, 0, 8, 8, 1};
    p_copy_b2t c3 = c1; c3.src = (uintptr_t)srcC; c3.tex = &t[1];
    p_copy_b2t c4 = c1; c4.src = (uintptr_t)srcD; c4.tex = &t[2];
    p_copy_b2t c5 = c1; c5.src = (uintptr_t)srcE; c5.tex = &t[3]; c5.r = (NVNcopyRegion){0, 0, 0, 4, 4, 1}; c5.has_view = 1; c5.view.set_levels = 1; c5.view.base_level = 2; c5.view.nlevels = 1;
    p_copy_b2t c6 = c1; c6.src = (uintptr_t)srcF; c6.tex = &t[4];
    p_copy_b2t tb = {0}; tb.src = (uintptr_t)srcD; tb.tex = &lin; tb.r = (NVNcopyRegion){0, 0, 0, 32, 1, 1};
    uint64_t bb[3] = {(uintptr_t)srcC2, (uintptr_t)srcC, 128};
    uint8_t *p = cmd;
    p = conf_rec(p, cmd_end, OP_COPY_STRIDE, &row64, sizeof row64);
    p = conf_rec(p, cmd_end, OP_COPY_B2T, &c1, sizeof c1);
    p = conf_rec(p, cmd_end, OP_COPY_STRIDE, &row0, sizeof row0);
    p = conf_rec(p, cmd_end, OP_COPY_B2T, &c2, sizeof c2);
    p = conf_rec(p, cmd_end, OP_COPY_B2B, bb, sizeof bb);
    p = conf_rec(p, cmd_end, OP_COPY_B2T, &c3, sizeof c3);
    p = conf_rec(p, cmd_end, OP_COPY_T2B, &tb, sizeof tb);
    p = conf_rec(p, cmd_end, OP_COPY_B2T, &c4, sizeof c4);
    if (sw) p = conf_rec(p, cmd_end, OP_COPY_B2T, &c5, sizeof c5);
    p = conf_rec(p, cmd_end, OP_COPY_STRIDE, &row80, sizeof row80);
    p = conf_rec(p, cmd_end, OP_COPY_B2T, &c6, sizeof c6);
    p = conf_rec(p, cmd_end, OP_COPY_STRIDE, &row0, sizeof row0);
    for (int i = 0; i < nck; i++) {
        p_copy_b2t px = {0}; px.src = (uintptr_t)rb + 16u * (unsigned)i; px.tex = &rt; px.r = (NVNcopyRegion){ck[i].x, ck[i].y, 0, 1, 1, 1};
        p = conf_rec(p, cmd_end, OP_SET_RT, &srt, sizeof srt);
        p = conf_rec(p, cmd_end, OP_SCISSOR, &all, sizeof all);
        p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cc, sizeof cc);
        p = rec_tri_draw_state(p, cmd_end, &gp, vbuf, ubo, 404 + ck[i].tex, ck[i].samp, 64, 64);
        p = conf_rec(p, cmd_end, OP_COPY_T2B, &px, sizeof px);
    }
    p = conf_rec(p, cmd_end, OP_END, NULL, 0);
    if (!p) { snprintf(out->detail, sizeof out->detail, "command buffer overflow"); goto done; }

    uint64_t waits0 = atomic_load(&vka_swbcn_n[VKA_SWBCN_WAITS]);
    q = nvn_new_serial();
    gpb_queue_activate(q);
    gpb_sub_begin(); gpb_exec(cmd);
    int ok = gpb_wait(gpb_sub_commit(), 2000000000ull);
    out->slow_path_waits = (int)(atomic_load(&vka_swbcn_n[VKA_SWBCN_WAITS]) - waits0);
    int md = 0, bad = -1;
    uint32_t got_bad = 0;
    for (int i = 0; i < nck; i++) {
        uint32_t got; memcpy(&got, rb + 16 * i, 4);
        int d = pn_vkb_conf_apart(got, ck[i].want);
        if (d > md) md = d;
        if (d > 1 && bad < 0) { bad = i; got_bad = got; }
    }
    out->bcn_copy_max_diff = md;
    out->metrics_mask |= CM_BCN_COPY_MAX_DIFF | CM_SLOW_PATH_WAITS;
    // The whole-level copies also wrote the blocks into the textures' block-linear storage (vka_tex_b2t_mirror): block 0,0 sits at its start. Checked where the pool
    // is placed memory (the mirror needs it); a part of a level (A's 8x8) is not mirrored, so A's first block stays red
    int mirror_ok = -1;
    if (pool.placed) {
        uint8_t a[8], b[8], c[8]; bc1_fill(a, 1, RED); bc1_fill(b, 1, MAG); bc1_fill(c, 1, HALF);
        mirror_ok = ok && !memcmp(t[0].mem, a, 8) && !memcmp(t[1].mem, b, 8) && !memcmp(t[2].mem, c, 8);
        out->mirror_ok = mirror_ok; out->metrics_mask |= CM_MIRROR_OK;
    }
    if (!ok) snprintf(out->detail, sizeof out->detail, "submission did not finish");
    else if (mirror_ok == 0) snprintf(out->detail, sizeof out->detail, "storage mirror: first blocks %02x%02x %02x%02x %02x%02x (want red, magenta, half)", t[0].mem[0], t[0].mem[1], t[1].mem[0], t[1].mem[1], t[2].mem[0], t[2].mem[1]);
    else if (bad >= 0) snprintf(out->detail, sizeof out->detail, "%s: %08x, want %08x (max diff %d, %s, slow waits %d)", ck[bad].what, got_bad, ck[bad].want, md, out->path, out->slow_path_waits);
    else {
        snprintf(out->detail, sizeof out->detail, "%d checks, max diff %d/255 (%s, slow waits %d)", nck, md, out->path, out->slow_path_waits);
        st = CONF_PASS;
    }
done:
    vka_draw_force(0);
    if (q) gpb_queue_forget(q);
    for (int i = 0; i < 5; i++) gpb_tex_release(&t[i]);
    gpb_tex_release(&lin); gpb_tex_release(&rt);
    gpb_prog_release(&gp); gpb_prog_release(&cp);
    conf_pool_destroy(&pool);
    return st;
}

// hal.watchdog: the stall watchdog (vka_dev.c, DM_VK_WATCHDOG) at a test threshold of 300 ms, checked every 50 ms. For each blocking call kind this runner can reach,
// a one-shot stall of 800 ms is put into the next such call (inside the stamped call, as a driver's would be), the call is made, and the dump must name that kind with
// an age within the threshold plus two check periods (the scale of the exit check: 5 s and 1 s give a dump by 7 s). Reached here: a replay submission
// (vkQueueSubmit), the completion thread's timeline wait (vkWaitSemaphores), a fence wait (vkWaitForFences) and a game thread's wait for a GPU fence (gpb_wait).
// The stall goes into the next call of that kind on whatever thread makes it, and the dump names the oldest stamp: a check that the call is named, not of which thread.
// Acquire, present and pipeline creation (no swapchain here) go through the same wrappers
static int wd_wait_dump(uint64_t dumps0, int ms) {   // waits for a dump after dumps0
    for (int i = 0; i < ms / 10 && vka_wd_dumps() == dumps0; i++) { struct timespec ts = {0, 10000000L}; nanosleep(&ts, NULL); }
    return vka_wd_dumps() != dumps0;
}
static conf_status_t run_hal_watchdog(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    enum { THRESH = 300, PERIOD = 50, STALL = 800 };
    vka_wd_test_config(THRESH, PERIOD);
    struct timespec settle = {0, 600000000L}; nanosleep(&settle, NULL);   // (the checker, in 500 ms slices while it was off, picks up the period)
    static const int kinds[] = {VKA_WD_SUBMIT, VKA_WD_WAIT_SEMAPHORES, VKA_WD_WAIT_FENCES, VKA_WD_GUEST_WAIT};
    static const char *const names[] = {"vkQueueSubmit", "vkWaitSemaphores", "vkWaitForFences", "guest fence wait"};
    int named = 0, max_age = 0; char bad[160] = "";
    VkFence fence = VK_NULL_HANDLE;
    VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, .flags = VK_FENCE_CREATE_SIGNALED_BIT};
    if (vk.vkCreateFence(V.dev, &fi, NULL, &fence)) fence = VK_NULL_HANDLE;
    uint8_t cmd[64]; uint8_t *p;
    uint64_t q = nvn_new_serial();
    gpb_queue_activate(q);
    for (int k = 0; k < (int)(sizeof kinds / sizeof *kinds); k++) {
        uint64_t d0 = vka_wd_dumps(), f = 0;
        int got;
        if (kinds[k] != VKA_WD_GUEST_WAIT) vka_wd_test_stall(kinds[k], STALL);
        if (kinds[k] == VKA_WD_SUBMIT || kinds[k] == VKA_WD_WAIT_SEMAPHORES) {
            // An empty submission: its vkQueueSubmit (on the replay thread, or this one inline), or the completion thread's timeline wait for it, takes the stall.
            // This thread looks for the dump before it waits for the fence itself, so its own wait is no stall of the same age
            p = conf_rec(cmd, cmd + sizeof cmd, OP_END, NULL, 0);
            if (!p) { snprintf(bad, sizeof bad, "command buffer overflow"); break; }
            gpb_sub_begin(); gpb_exec(cmd);
            f = gpb_sub_commit();
            got = wd_wait_dump(d0, STALL + 2000);
            gpb_wait(f, 5000000000ull);
        } else if (kinds[k] == VKA_WD_GUEST_WAIT) {   // a wait for the next fence, not submitted yet: a real stall of this thread (no injection)
            vka_wait_done(vka_fence_last() + 1, (uint64_t)STALL * 1000000ull);
            got = wd_wait_dump(d0, 500);
        } else {   // vkWaitForFences on a signalled fence, from this thread
            if (!fence) { snprintf(bad, sizeof bad, "no fence"); break; }
            vk.vkWaitForFences(V.dev, 1, &fence, VK_TRUE, 1000000000ull);
            got = wd_wait_dump(d0, 500);
        }
        int call = 0; uint64_t age = vka_wd_last(&call);
        if (!got || call != kinds[k]) {
            if (!bad[0]) snprintf(bad, sizeof bad, "%s: %s", names[k], got ? "a dump named another call" : "no dump");
            vka_wd_test_stall(VKA_WD_NONE, 0);
            continue;
        }
        named++; if ((int)age > max_age) max_age = (int)age;
        if (age > THRESH + 2 * PERIOD + 50 && !bad[0]) snprintf(bad, sizeof bad, "%s named at %llu ms (limit %d)", names[k], (unsigned long long)age, THRESH + 2 * PERIOD + 50);
        struct timespec gap = {(STALL + 100) / 1000, (long)((STALL + 100) % 1000) * 1000000L}; nanosleep(&gap, NULL);   // (the stalled call returns before the next case)
    }
    vka_wd_test_stall(VKA_WD_NONE, 0);   // (a case that broke off leaves no stall armed)
    // Breadcrumbs: one draw pass, waited for; the record the GPU wrote after it must name that pass (the frame and the replay's pass serial)
    int crumb_ok = 0; uint32_t crumb[4] = {0}, want_pass = 0, want_frame = 0;
    if (!bad[0]) {
        char err[200] = ""; prog_t gp, cp; conf_pool_t pool;
        if (!conf_ensure_progs(&gp, &cp, err, sizeof err)) snprintf(bad, sizeof bad, "shader lib error: %s", err);
        else if (!conf_pool_create(&pool, 8u << 20, "conformance hal.watchdog")) { snprintf(bad, sizeof bad, "pool alloc failed"); gpb_prog_release(&gp); gpb_prog_release(&cp); }
        else {
            vka_draw_force(1);
            uint8_t *vbuf = pool.base + (2u << 20), *ubo = pool.base + (3u << 20), *tex_mem = pool.base + (4u << 20);
            tex_t rt; conf_make_tex2d(&rt, pool.base, 64, 64, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_COMPRESSIBLE, 0);
            for (int i = 0; i < 64 * 64; i++) { uint32_t v = 0xffffffffu; memcpy(tex_mem + 4 * i, &v, 4); }
            tex_t ct; conf_make_tex2d(&ct, tex_mem, 64, 64, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_LINEAR, 256);
            gpb_tex_cpu_written(&ct); gpb_reg_tex(409, &ct, NULL);
            samp_par sp = {0}; sp.minf = sp.magf = NVN_MIN_FILTER_LINEAR; sp.ws = sp.wt = sp.wr = NVN_WRAP_MODE_REPEAT; sp.lod_max = 1000; sp.aniso = 1;
            gpb_reg_samp(11, &sp);
            static const float tri[3][4] = {{-0.8f, -0.8f, 0.5f, 0.5f}, {0.8f, -0.8f, 0.5f, 0.5f}, {0.0f, 0.8f, 0.5f, 0.5f}};
            memcpy(vbuf, tri, sizeof tri);
            float u[8] = {1.0f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.0f, 0.0f}; memcpy(ubo, u, sizeof u);
            uint8_t dc[2048]; const uint8_t *dend = dc + sizeof dc;
            p_set_rt srt = {0}; srt.n = 1; srt.color[0] = &rt;
            p_scissor all = {0, 0, 1 << 16, 1 << 16};
            uint8_t *dp = dc;
            dp = conf_rec(dp, dend, OP_SET_RT, &srt, sizeof srt);
            dp = conf_rec(dp, dend, OP_SCISSOR, &all, sizeof all);
            dp = vka_samp_id_rec(11, VK_FORMAT_R8G8B8A8_UNORM) ? rec_tri_draw_state(dp, dend, &gp, vbuf, ubo, 409, 11, 64, 64) : NULL;
            dp = conf_rec(dp, dend, OP_END, NULL, 0);
            if (!dp) snprintf(bad, sizeof bad, "breadcrumb draw not recorded");
            else {
                gpb_sub_begin(); gpb_exec(dc);
                uint64_t df = gpb_sub_commit();
                if (!gpb_wait(df, 3000000000ull)) snprintf(bad, sizeof bad, "breadcrumb draw did not finish");
                extern uint64_t vka_n_rp; uint64_t vka_frame(void);
                want_pass = (uint32_t)vka_n_rp; want_frame = (uint32_t)vka_frame();
                crumb_ok = vka_wd_crumb(crumb) && crumb[1] == want_pass && crumb[0] == want_frame;
                if (!crumb_ok && !bad[0]) snprintf(bad, sizeof bad, "breadcrumb frame %u pass %u, want frame %u pass %u", crumb[0], crumb[1], want_frame, want_pass);
            }
            vka_draw_force(0);
            gpb_tex_release(&ct); gpb_tex_release(&rt);
            gpb_prog_release(&gp); gpb_prog_release(&cp);
            conf_pool_destroy(&pool);
        }
    }
    out->wd_crumb_ok = crumb_ok; out->metrics_mask |= CM_WD_CRUMB_OK;
#ifdef TESTLAB_INJECT_DEVLOST
    // The exit check of a lost device: declared for real (the replay submits nothing more), with the host kept running so the report is written. The log's
    // "GPU hang: the last pass the GPU finished (breadcrumb)" line must name the pass in this scenario's detail
    if (crumb_ok) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
        struct PnLiveControls *live = vka_rt_live();
        if (live) atomic_store_explicit(&live->hang_exit, false, memory_order_release);
#endif
        vka_device_lost("an injected device loss (testlab devlost)");
        snprintf(bad, sizeof bad, "injected device loss after frame %u pass %u", want_frame, want_pass);
    }
#endif
    gpb_queue_forget(q);
    if (fence) vk.vkDestroyFence(V.dev, fence, NULL);
    vka_wd_test_config(0, 0);
    out->wd_named = named; out->wd_max_age_ms = max_age;
    out->metrics_mask |= CM_WD_NAMED | CM_WD_MAX_AGE_MS;
    if (bad[0]) { snprintf(out->detail, sizeof out->detail, "%d of 4 named, %s", named, bad); return CONF_FAIL; }
    snprintf(out->detail, sizeof out->detail, "4 of 4 blocking call kinds named, the latest at %d ms (threshold %d ms, check period %d ms); breadcrumb frame %u pass %u",
             max_age, THRESH, PERIOD, crumb[0], crumb[1]);
    return CONF_PASS;
}

static conf_status_t run_gfx_clear_readback(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    conf_pool_t pool;
    const size_t sz = 16u << 20;
    if (!conf_pool_create(&pool, sz, "conformance gfx.clear.readback")) {
        snprintf(out->detail, sizeof out->detail, "pool alloc failed");
        return CONF_FAIL;
    }
    uint8_t *rt_mem = pool.base;
    uint8_t *rb = pool.base + (4u << 20);
    tex_t rt;
    conf_make_tex2d(&rt, rt_mem, 1280, 720, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_COMPRESSIBLE, 0);
    // The self-test's clear/readback check: clear the target, clear a scissored square white, and read one texel from each clear.
    const float clear_rgba[4] = {1.0f, 0.0f, 0.0f, 1.0f};
    const float white_rgba[4] = {1.0f, 1.0f, 1.0f, 1.0f};
    p_set_rt srt = {0}; srt.n = 1; srt.color[0] = &rt;
    p_scissor all = {0, 0, 1 << 16, 1 << 16}, sq = {64, 64, 128, 128};
    p_clear_color cc = {0, 0xf, {clear_rgba[0], clear_rgba[1], clear_rgba[2], clear_rgba[3]}};
    p_clear_color cw = {0, 0xf, {white_rgba[0], white_rgba[1], white_rgba[2], white_rgba[3]}};
    p_copy_b2t r_full = {0};
    r_full.src = (uintptr_t)rb; r_full.tex = &rt; r_full.r = (NVNcopyRegion){1200, 650, 0, 1, 1, 1};
    p_copy_b2t r_scissor = r_full;
    r_scissor.src = (uintptr_t)rb + 16; r_scissor.r.xoffset = 100; r_scissor.r.yoffset = 100;
    uint8_t cmd[4096];
    const uint8_t *cmd_end = cmd + sizeof cmd;
    uint8_t *p = cmd;
    p = conf_rec(p, cmd_end, OP_SET_RT, &srt, sizeof srt);
    p = conf_rec(p, cmd_end, OP_SCISSOR, &all, sizeof all);
    p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cc, sizeof cc);
    p = conf_rec(p, cmd_end, OP_SCISSOR, &sq, sizeof sq);
    p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cw, sizeof cw);
    p = conf_rec(p, cmd_end, OP_SCISSOR, &all, sizeof all);
    p = conf_rec(p, cmd_end, OP_COPY_T2B, &r_full, sizeof r_full);
    p = conf_rec(p, cmd_end, OP_COPY_T2B, &r_scissor, sizeof r_scissor);
    p = conf_rec(p, cmd_end, OP_END, NULL, 0);
    if (!p) {
        gpb_tex_release(&rt);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "command buffer overflow");
        return CONF_FAIL;
    }
    uint64_t q = nvn_new_serial();
    gpb_queue_activate(q);
    gpb_sub_begin(); gpb_exec(cmd);
    uint64_t fence = gpb_sub_commit();
    int ok = gpb_wait(fence, 2000000000ull);
    uint32_t px_full = 0, px_scissor = 0;
    memcpy(&px_full, rb, 4);
    memcpy(&px_scissor, rb + 16, 4);
    uint32_t want_full = rgba8_of(clear_rgba), want_scissor = rgba8_of(white_rgba);
    int32_t full_diff = 0, scissor_diff = 0;
    int readback_ok = pn_gfx_clear_readback_check(px_full, px_scissor, want_full, want_scissor, 1, &full_diff, &scissor_diff) ? 1 : 0;
    out->full_px_diff = (int)full_diff;
    out->scissor_px_diff = (int)scissor_diff;
    out->readback_ok = (ok && readback_ok) ? 1 : 0;
    if (ok) out->metrics_mask |= CM_FULL_PX_DIFF | CM_SCISSOR_PX_DIFF | CM_READBACK_OK;
    gpb_queue_forget(q);
    gpb_tex_release(&rt);
    conf_pool_destroy(&pool);
    snprintf(out->detail, sizeof out->detail,
             "clear/readback full=%08x(want %08x diff=%d) scissor=%08x(want %08x diff=%d) fence=%s",
             px_full, want_full, out->full_px_diff, px_scissor, want_scissor, out->scissor_px_diff,
             ok ? "done" : "timed out");
    if (!ok || !readback_ok || out->full_px_diff > 1 || out->scissor_px_diff > 1) {
        return CONF_FAIL;
    }
    return CONF_PASS;
}

static conf_status_t run_tex_rt_linger(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    conf_pool_t pool;
    const size_t sz = 16u << 20;
    if (!conf_pool_create(&pool, sz, "conformance tex.rt_linger")) {
        snprintf(out->detail, sizeof out->detail, "pool alloc failed");
        return CONF_FAIL;
    }
    enum { LINGER_SLOTS = 8 };
    typedef struct {
        tex_t rt0, rt1;
        uint8_t cmd[1024];
        uint64_t fence;
        int active;
    } rt_linger_slot_t;
    rt_linger_slot_t *slots = calloc(LINGER_SLOTS, sizeof *slots);
    if (!slots) {
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "oom rt linger slots");
        return CONF_FAIL;
    }

    uint8_t *rb = pool.base + (12u << 20);
    uint64_t q = nvn_new_serial();
    gpb_queue_activate(q);

    double rss0 = 0.0;
    int rss0_sampled = 0;
    int bad = 0, overflow = 0, iterations = 0;
    for (int it = 0; it < 200; it++) {
        rt_linger_slot_t *s = &slots[it % LINGER_SLOTS];
        if (s->active) {
            if (!gpb_wait(s->fence, 2000000000ull)) bad++;
            gpb_tex_release(&s->rt0);
            gpb_tex_release(&s->rt1);
            s->active = 0;
        }
        if (it == 16) { rss0 = conf_rss_mb(); rss0_sampled = 1; }
        gpb_set_frame((uint64_t)(it + 1));
        uint32_t w0 = (it & 1) ? 256 : 192, h0 = (it & 2) ? 256 : 192;
        conf_make_tex2d(&s->rt0, pool.base, w0, h0, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_COMPRESSIBLE, 0);
        conf_make_tex2d(&s->rt1, pool.base + (4u << 20), 256, 256, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_COMPRESSIBLE, 0);

        float col0[4] = {(float)(it % 17) / 16.0f, 0.25f, 0.75f, 1.0f};
        float col1[4] = {0.125f, (float)(it % 13) / 12.0f, 0.5f, 1.0f};
        p_set_rt srt0 = {0}; srt0.n = 1; srt0.color[0] = &s->rt0;
        p_set_rt srt1 = {0}; srt1.n = 1; srt1.color[0] = &s->rt1;
        p_scissor all = {0, 0, 1 << 16, 1 << 16};
        p_clear_color cc0 = {0, 0xf, {col0[0], col0[1], col0[2], col0[3]}};
        p_clear_color cc1 = {0, 0xf, {col1[0], col1[1], col1[2], col1[3]}};

        const uint8_t *cmd_end = s->cmd + sizeof s->cmd;
        uint8_t *p = s->cmd;
        p = conf_rec(p, cmd_end, OP_SET_RT, &srt0, sizeof srt0);
        p = conf_rec(p, cmd_end, OP_SCISSOR, &all, sizeof all);
        p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cc0, sizeof cc0);
        p = conf_rec(p, cmd_end, OP_SET_RT, &srt1, sizeof srt1);
        p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cc1, sizeof cc1);
        int check_rb = (it % 25) == 24;
        if (check_rb) {
            p_copy_b2t r0 = {0}; r0.src = (uintptr_t)rb; r0.tex = &s->rt0; r0.r = (NVNcopyRegion){8, 8, 0, 1, 1, 1};
            p_copy_b2t r1 = {0}; r1.src = (uintptr_t)rb + 16; r1.tex = &s->rt1; r1.r = (NVNcopyRegion){8, 8, 0, 1, 1, 1};
            p = conf_rec(p, cmd_end, OP_COPY_T2B, &r0, sizeof r0);
            p = conf_rec(p, cmd_end, OP_COPY_T2B, &r1, sizeof r1);
        }
        p = conf_rec(p, cmd_end, OP_END, NULL, 0);
        if (!p) {
            gpb_tex_release(&s->rt0);
            gpb_tex_release(&s->rt1);
            overflow = 1;
            break;
        }

        gpb_sub_begin(); gpb_exec(s->cmd);
        s->fence = gpb_sub_commit();
        s->active = 1;
        if (check_rb) {
            if (!gpb_wait(s->fence, 2000000000ull)) bad++;
            uint32_t g0 = 0, g1 = 0;
            memcpy(&g0, rb, 4); memcpy(&g1, rb + 16, 4);
            if (!pn_gfx_clear_readback_check(g0, g1, rgba8_of(col0), rgba8_of(col1), 1, NULL, NULL)) bad++;
            gpb_tex_release(&s->rt0);
            gpb_tex_release(&s->rt1);
            s->active = 0;
        }
        iterations++;
    }
    for (int i = 0; i < LINGER_SLOTS; i++) {
        if (!slots[i].active) continue;
        if (!gpb_wait(slots[i].fence, 2000000000ull)) bad++;
        gpb_tex_release(&slots[i].rt0);
        gpb_tex_release(&slots[i].rt1);
        slots[i].active = 0;
    }
    gpb_finish();
    gpb_queue_forget(q);
    free(slots);
    double rss1 = conf_rss_mb();
    out->rss_delta_mb = rss1 - rss0;
    out->iterations = iterations;
    out->bad_count = bad;
    out->metrics_mask |= CM_ITERATIONS | CM_BAD_COUNT;
    if (rss0_sampled) out->metrics_mask |= CM_RSS_DELTA_MB;
    conf_pool_destroy(&pool);

    if (overflow) {
        snprintf(out->detail, sizeof out->detail, "command buffer overflow");
        return CONF_FAIL;
    }
    if (bad || out->rss_delta_mb > 8.0) {
        snprintf(out->detail, sizeof out->detail, "200 rapid RT cycles bad=%d rss_delta=%.2f MiB", bad, out->rss_delta_mb);
        return CONF_FAIL;
    }
    snprintf(out->detail, sizeof out->detail, "200 rapid RT create/draw/linger cycles rss_delta=%.2f MiB", out->rss_delta_mb);
    return CONF_PASS;
}

static conf_status_t run_rg_coalesce(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    char err[200] = "";
    prog_t gp, cp;
    if (!conf_ensure_progs(&gp, &cp, err, sizeof err)) {
        snprintf(out->detail, sizeof out->detail, "shader lib error: %s", err);
        return CONF_FAIL;
    }
    conf_pool_t pool;
    const size_t sz = 16u << 20;
    if (!conf_pool_create(&pool, sz, "conformance rg.coalesce")) {
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        snprintf(out->detail, sizeof out->detail, "pool alloc failed");
        return CONF_FAIL;
    }
    vka_draw_force(1);

    uint8_t *rt_mem = pool.base;
    uint8_t *tex_mem = pool.base + (2u << 20);
    uint8_t *vbuf = pool.base + (4u << 20);
    uint8_t *ubo = pool.base + (5u << 20);
    uint8_t *rb = pool.base + (6u << 20);

    tex_t rt; conf_make_tex2d(&rt, rt_mem, 256, 256, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_COMPRESSIBLE, 0);
    for (int i = 0; i < 64 * 64; i++) { uint32_t v = 0xffffffffu; memcpy(tex_mem + 4 * i, &v, 4); }
    tex_t ct; conf_make_tex2d(&ct, tex_mem, 64, 64, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_LINEAR, 256);
    gpb_tex_cpu_written(&ct);
    gpb_reg_tex(402, &ct, NULL);
    samp_par sp = {0}; sp.minf = sp.magf = NVN_MIN_FILTER_LINEAR; sp.ws = sp.wt = sp.wr = NVN_WRAP_MODE_REPEAT; sp.lod_max = 1000; sp.aniso = 1;
    gpb_reg_samp(7, &sp);
    if (!vka_samp_id_rec(7, VK_FORMAT_R8G8B8A8_UNORM)) {
        vka_draw_force(0);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "sampler registration failed");
        return CONF_FAIL;
    }

    static const float tri[3][2] = {{-0.8f, -0.8f}, {0.8f, -0.8f}, {0.0f, 0.8f}};
    for (int i = 0; i < 3; i++) { float v[4] = {tri[i][0], tri[i][1], 0.5f, 0.5f}; memcpy(vbuf + 16 * i, v, 16); }
    float u[8] = {1.0f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.0f, 0.0f};
    memcpy(ubo, u, sizeof u);

    uint8_t cmd[8192];
    const uint8_t *cmd_end = cmd + sizeof cmd;
    p_set_rt srt = {0}; srt.n = 1; srt.color[0] = &rt;
    p_scissor all = {0, 0, 1 << 16, 1 << 16};
    p_clear_color cc = {0, 0xf, {0.0f, 0.0f, 0.0f, 1.0f}};
    uint32_t bar_bits = 0x1fff;
    p_copy_b2t r_out = {0}; r_out.src = (uintptr_t)rb; r_out.tex = &rt; r_out.r = (NVNcopyRegion){128, 128, 0, 1, 1, 1};

    uint8_t *p = cmd;
    p = conf_rec(p, cmd_end, OP_SET_RT, &srt, sizeof srt);
    p = conf_rec(p, cmd_end, OP_SCISSOR, &all, sizeof all);
    p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cc, sizeof cc);
    for (int d = 0; d < 4; d++) {
        p = rec_tri_draw_state(p, cmd_end, &gp, vbuf, ubo, 402, 7, 256, 256);
        if (d < 3) p = conf_rec(p, cmd_end, OP_BARRIER, &bar_bits, sizeof bar_bits);
    }
    p = conf_rec(p, cmd_end, OP_COPY_T2B, &r_out, sizeof r_out);
    p = conf_rec(p, cmd_end, OP_END, NULL, 0);
    if (!p) {
        vka_draw_force(0);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "command buffer overflow");
        return CONF_FAIL;
    }

    uint64_t rp0, bf0, bs0, bk0, rp1, bf1, bs1, bk1;
    vka_rp_stats(&rp0, &bf0, &bs0, &bk0);
    uint64_t q = nvn_new_serial();
    gpb_queue_activate(q);
    gpb_sub_begin(); gpb_exec(cmd);
    uint64_t f = gpb_sub_commit();
    int ok = gpb_wait(f, 2000000000ull);
    vka_rp_stats(&rp1, &bf1, &bs1, &bk1);

    uint32_t got = 0; memcpy(&got, rb, 4);
    uint32_t want = rgba8_of(CONF_TINT);

    out->rp_delta = rp1 - rp0;
    out->bar_full_delta = bf1 - bf0;
    out->bar_scoped_delta = bs1 - bs0;
    out->bar_kept_delta = bk1 - bk0;
    out->has_rp_metrics = 1;
    out->pixel_ok = (ok && got == want) ? 1 : 0;
    out->metrics_mask |= CM_RP_DELTA | CM_BAR_FULL_DELTA | CM_BAR_SCOPED_DELTA |
                         CM_BAR_KEPT_DELTA | CM_PIXEL_OK;

    vka_draw_force(0);
    gpb_queue_forget(q);
    gpb_tex_release(&ct); gpb_tex_release(&rt);
    gpb_prog_release(&gp); gpb_prog_release(&cp);
    conf_pool_destroy(&pool);

    int bar_keep_on = VKA_ENV("DM_VK_BAR_KEEP", 1);
    out->bar_keep_on = bar_keep_on ? 1 : 0;
    out->metrics_mask |= CM_BAR_KEEP_ON;
    if (!ok || got != want || out->rp_delta != 1 || (bar_keep_on && out->bar_kept_delta != 3)) {
        snprintf(out->detail, sizeof out->detail, "ok=%d px=%08x(want %08x) rp=%llu bar_kept=%llu(keep=%d)",
                 ok, got, want, (unsigned long long)out->rp_delta, (unsigned long long)out->bar_kept_delta, bar_keep_on);
        return CONF_FAIL;
    }
    snprintf(out->detail, sizeof out->detail, "4 draws + 3 barriers -> rp=%llu bar_full=%llu bar_scoped=%llu bar_kept=%llu",
             (unsigned long long)out->rp_delta, (unsigned long long)out->bar_full_delta,
             (unsigned long long)out->bar_scoped_delta, (unsigned long long)out->bar_kept_delta);
    return CONF_PASS;
}

static conf_status_t run_perf_soak(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    char err[200] = "";
    prog_t gp, cp;
    if (!conf_ensure_progs(&gp, &cp, err, sizeof err)) {
        snprintf(out->detail, sizeof out->detail, "shader lib error: %s", err);
        return CONF_FAIL;
    }
    conf_pool_t pool;
    const size_t sz = 16u << 20;
    if (!conf_pool_create(&pool, sz, "conformance perf.soak")) {
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        snprintf(out->detail, sizeof out->detail, "pool alloc failed");
        return CONF_FAIL;
    }
    vka_draw_force(1);

    uint8_t *rt_mem = pool.base;
    uint8_t *tex_mem = pool.base + (2u << 20);
    uint8_t *vbuf = pool.base + (4u << 20);
    uint8_t *ubo = pool.base + (5u << 20);

    tex_t rt; conf_make_tex2d(&rt, rt_mem, 256, 256, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_COMPRESSIBLE, 0);
    for (int i = 0; i < 64 * 64; i++) { uint32_t v = 0xffffffffu; memcpy(tex_mem + 4 * i, &v, 4); }
    tex_t ct; conf_make_tex2d(&ct, tex_mem, 64, 64, NVN_FORMAT_RGBA8, NVN_TEXTURE_FLAGS_LINEAR, 256);
    gpb_tex_cpu_written(&ct);
    gpb_reg_tex(403, &ct, NULL);
    samp_par sp = {0}; sp.minf = sp.magf = NVN_MIN_FILTER_LINEAR; sp.ws = sp.wt = sp.wr = NVN_WRAP_MODE_REPEAT; sp.lod_max = 1000; sp.aniso = 1;
    gpb_reg_samp(8, &sp);
    if (!vka_samp_id_rec(8, VK_FORMAT_R8G8B8A8_UNORM)) {
        vka_draw_force(0);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "sampler registration failed");
        return CONF_FAIL;
    }

    static const float tri[3][2] = {{-0.6f, -0.6f}, {0.6f, -0.6f}, {0.0f, 0.6f}};
    for (int i = 0; i < 3; i++) { float v[4] = {tri[i][0], tri[i][1], 0.5f, 0.5f}; memcpy(vbuf + 16 * i, v, 16); }
    float u[8] = {1.0f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.0f, 0.0f};
    memcpy(ubo, u, sizeof u);

    // 1,000 draws/frame into a single RenderPass
    enum { DRAWS_PER_FRAME = 1000 };
    size_t cmd_cap = 256u << 10;
    uint8_t *cmd = malloc(cmd_cap);
    if (!cmd) {
        vka_draw_force(0);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "oom cmd buffer");
        return CONF_FAIL;
    }

    p_set_rt srt = {0}; srt.n = 1; srt.color[0] = &rt;
    p_scissor all = {0, 0, 1 << 16, 1 << 16};
    p_clear_color cc = {0, 0xf, {0.0f, 0.0f, 0.0f, 1.0f}};
    p_draw dr = {0}; dr.prim = NVN_DRAW_PRIMITIVE_TRIANGLES; dr.count = 3; dr.instances = 1;

    const uint8_t *cmd_end = cmd + cmd_cap;
    uint8_t *p = cmd;
    p = conf_rec(p, cmd_end, OP_SET_RT, &srt, sizeof srt);
    p = conf_rec(p, cmd_end, OP_SCISSOR, &all, sizeof all);
    p = conf_rec(p, cmd_end, OP_CLEAR_COLOR, &cc, sizeof cc);
    p = rec_tri_draw_state(p, cmd_end, &gp, vbuf, ubo, 403, 8, 256, 256);
    for (int d = 1; d < DRAWS_PER_FRAME; d++) p = conf_rec(p, cmd_end, OP_DRAW, &dr, sizeof dr);
    p = conf_rec(p, cmd_end, OP_END, NULL, 0);
    if (!p) {
        free(cmd);
        vka_draw_force(0);
        gpb_tex_release(&ct); gpb_tex_release(&rt);
        gpb_prog_release(&gp); gpb_prog_release(&cp);
        conf_pool_destroy(&pool);
        snprintf(out->detail, sizeof out->detail, "command buffer overflow");
        return CONF_FAIL;
    }

    double target_sec = 3.0;
    const char *env_sec = getenv("DM_CONF_SOAK_SEC");
    if (env_sec && atof(env_sec) > 0.0) target_sec = atof(env_sec);
    int min_frames = 30;
    const char *env_frames = getenv("DM_CONF_SOAK_FRAMES");
    if (env_frames && atoi(env_frames) > 0) min_frames = atoi(env_frames);

    uint64_t q = nvn_new_serial();
    gpb_queue_activate(q);

    enum { WARMUP_FRAMES = 32 };
    const uint64_t WARMUP_MIN_NS = 1500000000ull;
    uint64_t t_warmup0 = conf_mono_ns();
    uint64_t t_start = 0, t_pw = 0, ops0 = 0, subs0 = 0, rec0 = 0;
    double rss_pre = conf_rss_mb(), rss0 = 0.0, rss_mid = 0.0, temp0 = conf_temp_c(), pw_sum = 0.0;
    int frames = 0, warmup_frames = 0, timed_out = 0, pw_n = 0, mid_taken = 0;
    for (;;) {
        gpb_set_frame((uint64_t)(frames + 1));
        gpb_sub_begin(); gpb_exec(cmd);
        uint64_t f = gpb_sub_commit();
        if (!gpb_wait(f, 5000000000ull)) { timed_out = 1; break; }
        frames++;
        uint64_t now = conf_mono_ns();
        if (!t_start) {
            if (frames >= WARMUP_FRAMES && (now - t_warmup0) >= WARMUP_MIN_NS) {
                t_start = now;
                warmup_frames = frames;
                vka_exec_counts(&ops0, &subs0, &rec0);
                rss0 = conf_rss_mb();
                double pw = conf_power_w();
                if (pw > 0.0) { pw_sum += pw; pw_n++; }
                t_pw = t_start;
            }
            continue;
        }
        if (now - t_pw >= 200000000ull) {
            double pw = conf_power_w();
            if (pw > 0.0) { pw_sum += pw; pw_n++; }
            t_pw = now;
        }
        double el = (double)(now - t_start) / 1e9;
        if (!mid_taken && el >= target_sec * 0.5) {
            rss_mid = conf_rss_mb();
            mid_taken = 1;
        }
        if ((frames - warmup_frames) >= min_frames && el >= target_sec) break;
    }
    gpb_finish();
    if (t_start) {
        double pw = conf_power_w();
        if (pw > 0.0) { pw_sum += pw; pw_n++; }
    }
    uint64_t ops1 = 0, subs1 = 0, rec1 = 0;
    vka_exec_counts(&ops1, &subs1, &rec1);
    double elapsed_s = t_start ? (double)(conf_mono_ns() - t_start) / 1e9 : 0.001;
    int measured_frames = t_start ? (frames - warmup_frames) : frames;
    double rss1 = conf_rss_mb(), temp1 = conf_temp_c();
    double base_rss = rss0 > 0.0 ? rss0 : rss_pre;
    if (!mid_taken) rss_mid = base_rss;
    double warmup_rss = rss0 > 0.0 ? (rss0 - rss_pre) : 0.0;
    double plateau_rss = rss_mid - base_rss;
    double slope_rss = rss1 - rss_mid;

    out->fps_avg = measured_frames / (elapsed_s > 0.0 ? elapsed_s : 0.001);
    out->cpu_frame_ms = measured_frames > 0 ? (double)(rec1 - rec0) / 1e6 / (double)measured_frames : 0.0;
    out->gpu_frame_ms = measured_frames > 0 ? (elapsed_s * 1000.0) / (double)measured_frames : 0.0;
    out->power_w_avg = pw_n > 0 ? pw_sum / (double)pw_n : 0.0;
    out->rss_delta_mb = rss1 - base_rss;
    out->temp_delta_c = (temp0 > 0.0 && temp1 > 0.0) ? (temp1 - temp0) : 0.0;
    out->has_perf_metrics = 1;
    out->frames = measured_frames;
    out->warmup_rss_mb = warmup_rss;
    out->plateau_rss_mb = plateau_rss;
    out->slope_rss_mb = slope_rss;
    out->timed_out = timed_out ? 1 : 0;
    int measured_phase = t_start != 0 && measured_frames > 0;
    int base_rss_sampled = base_rss > 0.0;
    int rss1_sampled = rss1 > 0.0;
    int mid_sampled = mid_taken && rss_mid > 0.0;
    uint64_t mm = CM_TIMED_OUT;
    if (measured_phase) {
        mm |= CM_FRAMES | CM_FPS_AVG | CM_CPU_FRAME_MS | CM_GPU_FRAME_MS;
        if (rss0 > 0.0 && rss_pre > 0.0) mm |= CM_WARMUP_RSS_MB;
        if (mid_sampled && base_rss_sampled) mm |= CM_PLATEAU_RSS_MB;
        if (mid_sampled && rss1_sampled) mm |= CM_SLOPE_RSS_MB;
    }
    if (base_rss_sampled && rss1_sampled) mm |= CM_RSS_DELTA_MB;
    if (temp0 > 0.0 && temp1 > 0.0) mm |= CM_TEMP_DELTA_C;
    if (pw_n > 0) mm |= CM_POWER_W_AVG;
    out->metrics_mask |= mm;

    free(cmd);
    vka_draw_force(0);
    gpb_queue_forget(q);
    gpb_tex_release(&ct); gpb_tex_release(&rt);
    gpb_prog_release(&gp); gpb_prog_release(&cp);
    conf_pool_destroy(&pool);

    if (timed_out || slope_rss > 2.0 || out->rss_delta_mb > 12.0) {
        snprintf(out->detail, sizeof out->detail,
                 "frames=%d timed_out=%d warmup_rss=%.2f MiB plateau_rss=%.2f MiB slope_rss=%.2f MiB rss_delta=%.2f MiB",
                 frames, timed_out, warmup_rss, plateau_rss, slope_rss, out->rss_delta_mb);
        return CONF_FAIL;
    }
    snprintf(out->detail, sizeof out->detail,
             "%d frames x %d draws: fps=%.1f cpu=%.2f ms frame=%.2f ms warmup_rss=%.2f MiB plateau_rss=%.2f MiB slope_rss=%.2f MiB rss_delta=%.2f MiB",
             measured_frames, DRAWS_PER_FRAME, out->fps_avg, out->cpu_frame_ms, out->gpu_frame_ms,
             warmup_rss, plateau_rss, slope_rss, out->rss_delta_mb);
    return CONF_PASS;
}

#ifdef NX_LSFG
static const uint32_t k_nop_comp_spv[] = {
    0x07230203u, 0x00010000u, 0x00000000u, 0x00000005u, 0x00000000u,
    (2u << 16) | 17u, 1u,                                 /* OpCapability Shader */
    (3u << 16) | 14u, 0u, 1u,                             /* OpMemoryModel Logical GLSL450 */
    (5u << 16) | 15u, 5u, 4u, 0x6e69616du, 0x00000000u,   /* OpEntryPoint GLCompute %4 "main" */
    (6u << 16) | 16u, 4u, 17u, 1u, 1u, 1u,                /* OpExecutionMode %4 LocalSize 1 1 1 */
    (2u << 16) | 19u, 1u,                                 /* %1 = OpTypeVoid */
    (3u << 16) | 33u, 2u, 1u,                             /* %2 = OpTypeFunction %1 */
    (5u << 16) | 54u, 1u, 4u, 0u, 2u,                     /* %4 = OpFunction %1 None %2 */
    (2u << 16) | 248u, 3u,                                /* %3 = OpLabel */
    (1u << 16) | 253u,                                    /* OpReturn */
    (1u << 16) | 56u,                                     /* OpFunctionEnd */
};

static const uint32_t k_lsfg_perf_ids[LSFG_NMODULES] = {
    LSFG_SH_MIPMAPS, LSFG_SH_GENERATE,
    280u, 281u, 282u, 283u, 284u, 285u, 286u, 287u, 288u, 289u,
    290u, 291u, 292u, 293u, 294u, 295u, 296u, 297u, 298u, 299u,
    300u, 301u, 302u,
};

typedef struct {
    VkImage img[LSFG_MAX_GENERATIONS];
    VkDeviceMemory mem[LSFG_MAX_GENERATIONS];
    VkImageView view[LSFG_MAX_GENERATIONS];
} fg_smoke_outs_t;

static void fg_smoke_outs_free(fg_smoke_outs_t *o) {
    for (int i = 0; i < LSFG_MAX_GENERATIONS; i++) {
        if (o->view[i]) vk.vkDestroyImageView(V.dev, o->view[i], NULL);
        if (o->img[i]) vk.vkDestroyImage(V.dev, o->img[i], NULL);
        if (o->mem[i]) vk.vkFreeMemory(V.dev, o->mem[i], NULL);
    }
    memset(o, 0, sizeof *o);
}

static int fg_smoke_outs_alloc(fg_smoke_outs_t *o, VkExtent2D ext) {
    memset(o, 0, sizeof *o);
    for (int i = 0; i < LSFG_MAX_GENERATIONS; i++) {
        VkImageCreateInfo ci = {
            VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D,
            .format = VK_FORMAT_R8G8B8A8_UNORM, .extent = {ext.width, ext.height, 1},
            .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL,
            .usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
        };
        if (vk.vkCreateImage(V.dev, &ci, NULL, &o->img[i]) != VK_SUCCESS) { fg_smoke_outs_free(o); return 0; }
        VkMemoryRequirements mr = {0};
        vk.vkGetImageMemoryRequirements(V.dev, o->img[i], &mr);
        uint32_t mt = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
        if (mt == UINT32_MAX) { fg_smoke_outs_free(o); return 0; }
        VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = mt};
        if (vk.vkAllocateMemory(V.dev, &ai, NULL, &o->mem[i]) != VK_SUCCESS ||
            vk.vkBindImageMemory(V.dev, o->img[i], o->mem[i], 0) != VK_SUCCESS) {
            fg_smoke_outs_free(o);
            return 0;
        }
        VkImageViewCreateInfo vi = {
            VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = o->img[i],
            .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = VK_FORMAT_R8G8B8A8_UNORM,
            .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1},
        };
        if (vk.vkCreateImageView(V.dev, &vi, NULL, &o->view[i]) != VK_SUCCESS) { fg_smoke_outs_free(o); return 0; }
    }
    return 1;
}
#endif

static conf_status_t run_fg_chain_smoke(ANativeWindow *w, conf_res_t *out) {
    (void)w;
#ifndef NX_LSFG
    snprintf(out->detail, sizeof out->detail, "NX_LSFG disabled in this build");
    return CONF_SKIP;
#else
    if (!ensure_vka(out)) return CONF_SKIP;
    VkPhysicalDeviceVulkan12Features f12 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES};
    VkPhysicalDeviceFeatures2 f2 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f12};
    vk.vkGetPhysicalDeviceFeatures2(V.pd, &f2);
    if (!f12.shaderFloat16 || !f2.features.shaderStorageImageExtendedFormats || !f2.features.shaderStorageImageWriteWithoutFormat) {
        snprintf(out->detail, sizeof out->detail, "skip: GPU lacks float16 or extended storage image features");
        return CONF_SKIP;
    }
    VkFormat req_fmts[3] = {VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R8_UNORM, VK_FORMAT_R16G16B16A16_SFLOAT};
    for (int i = 0; i < 3; i++) {
        VkFormatProperties fp = {0};
        vk.vkGetPhysicalDeviceFormatProperties(V.pd, req_fmts[i], &fp);
        if (!(fp.optimalTilingFeatures & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT) ||
            !(fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT)) {
            snprintf(out->detail, sizeof out->detail, "skip: format %d lacks storage or linear filter", req_fmts[i]);
            return CONF_SKIP;
        }
    }

    PFN_vkDestroyCommandPool pfn_destroy_cp = vk.vkDestroyCommandPool;   // the table's: it passes what the pool was made with
    PFN_vkResetCommandPool pfn_reset_cp = (PFN_vkResetCommandPool)vk.vkGetDeviceProcAddr(V.dev, "vkResetCommandPool");
    lsfg_modules mods = {0};
    mods.n = LSFG_NMODULES;
    for (int i = 0; i < LSFG_NMODULES; i++) {
        mods.m[i].id = k_lsfg_perf_ids[i];
        mods.m[i].nwords = (uint32_t)(sizeof k_nop_comp_spv / sizeof k_nop_comp_spv[0]);
        mods.m[i].words = (uint32_t *)k_nop_comp_spv;
    }

    VkCommandPool cpool = VK_NULL_HANDLE;
    VkCommandBuffer cb = VK_NULL_HANDLE;
    VkCommandPoolCreateInfo cpi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = V.qf};
    if (vk.vkCreateCommandPool(V.dev, &cpi, NULL, &cpool) != VK_SUCCESS) {
        snprintf(out->detail, sizeof out->detail, "vkCreateCommandPool failed");
        return CONF_FAIL;
    }
    VkCommandBufferAllocateInfo cai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = cpool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    if (vk.vkAllocateCommandBuffers(V.dev, &cai, &cb) != VK_SUCCESS) {
        if (pfn_destroy_cp) pfn_destroy_cp(V.dev, cpool, NULL);
        snprintf(out->detail, sizeof out->detail, "vkAllocateCommandBuffers failed");
        return CONF_FAIL;
    }

    int native_tested = 0;
    out->native_tested = 0;
    out->metrics_mask |= CM_NATIVE_TESTED;
    if (!g_conf_force_no_null_desc && V.null_desc) {
        lsfg_chain_destroy_cache();
        lsfg_chain_set_force_dummy(0);
        fg_smoke_outs_t n_outs;
        if (!fg_smoke_outs_alloc(&n_outs, (VkExtent2D){64, 64})) {
            lsfg_chain_set_force_dummy(-1);
            if (pfn_destroy_cp) pfn_destroy_cp(V.dev, cpool, NULL);
            snprintf(out->detail, sizeof out->detail, "native output image allocation failed");
            return CONF_FAIL;
        }
        lsfg_chain *nc = lsfg_chain_new(&mods, (VkExtent2D){64, 64}, 0.5f, n_outs.img, n_outs.view);
        int n_dummy = nc ? lsfg_chain_dummy_active(nc) : -1;
        VkResult nr = nc ? vk.vkBeginCommandBuffer(cb, &(VkCommandBufferBeginInfo){VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT}) : VK_ERROR_INITIALIZATION_FAILED;
        if (!nr) {
            lsfg_chain_shared(nc, cb, 0);
            lsfg_chain_shared(nc, cb, 1);
            lsfg_chain_generate(nc, cb, 1, 1, 0);
            nr = vk.vkEndCommandBuffer(cb);
        }
        if (!nr) {
            VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cb};
            pthread_mutex_lock(&V.qmu);
            nr = vk.vkQueueSubmit(V.q, 1, &si, VK_NULL_HANDLE);
            pthread_mutex_unlock(&V.qmu);
            if (!nr && !vka_queue_idle()) nr = VK_TIMEOUT;
        }
        lsfg_chain_free(nc);
        fg_smoke_outs_free(&n_outs);
        if (pfn_reset_cp) pfn_reset_cp(V.dev, cpool, 0);
        if (!nc || n_dummy != 0 || nr != VK_SUCCESS) {
            lsfg_chain_set_force_dummy(-1);
            lsfg_chain_destroy_cache();
            if (pfn_destroy_cp) pfn_destroy_cp(V.dev, cpool, NULL);
            snprintf(out->detail, sizeof out->detail, "native path failed: nc=%p dummy=%d vk=%d", (void *)nc, n_dummy, nr);
            return CONF_FAIL;
        }
        native_tested = 1;
        out->native_tested = 1;
    }

    lsfg_chain_destroy_cache();
    lsfg_chain_set_force_dummy(1);

    fg_smoke_outs_t outs;
    if (!fg_smoke_outs_alloc(&outs, (VkExtent2D){64, 64})) {
        lsfg_chain_set_force_dummy(-1);
        if (pfn_destroy_cp) pfn_destroy_cp(V.dev, cpool, NULL);
        snprintf(out->detail, sizeof out->detail, "output image allocation failed");
        return CONF_FAIL;
    }

    lsfg_chain *c = lsfg_chain_new(&mods, (VkExtent2D){64, 64}, 0.5f, outs.img, outs.view);
    if (!c) {
        fg_smoke_outs_free(&outs);
        lsfg_chain_set_force_dummy(-1);
        lsfg_chain_destroy_cache();
        if (pfn_destroy_cp) pfn_destroy_cp(V.dev, cpool, NULL);
        snprintf(out->detail, sizeof out->detail, "lsfg_chain_new failed under dummy descriptor fallback");
        return CONF_FAIL;
    }

    int dummy_ok = lsfg_chain_dummy_active(c);
    int slabs = lsfg_chain_slab_count(c);
    int cold_hits = lsfg_chain_pcache_hits(c);
    out->dummy_ok = dummy_ok ? 1 : 0;
    out->slabs = slabs;
    out->metrics_mask |= CM_DUMMY_OK | CM_SLABS;

    VkCommandBufferBeginInfo cbi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    VkResult r = vk.vkBeginCommandBuffer(cb, &cbi);
    if (!r) {
        lsfg_chain_shared(c, cb, 0);
        lsfg_chain_shared(c, cb, 1);
        lsfg_chain_generate(c, cb, 1, 1, 0);
        r = vk.vkEndCommandBuffer(cb);
    }
    if (!r) {
        VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cb};
        pthread_mutex_lock(&V.qmu);
        r = vk.vkQueueSubmit(V.q, 1, &si, VK_NULL_HANDLE);
        pthread_mutex_unlock(&V.qmu);
        if (!r && !vka_queue_idle()) r = VK_TIMEOUT;
    }
    lsfg_chain_free(c);
    fg_smoke_outs_free(&outs);
    if (pfn_reset_cp) pfn_reset_cp(V.dev, cpool, 0);

    if (r != VK_SUCCESS || !dummy_ok || slabs < 1 || slabs > 8) {
        lsfg_chain_set_force_dummy(-1);
        lsfg_chain_destroy_cache();
        if (pfn_destroy_cp) pfn_destroy_cp(V.dev, cpool, NULL);
        snprintf(out->detail, sizeof out->detail, "smoke failed: vk=%d dummy=%d slabs=%d cold_hits=%d", r, dummy_ok, slabs, cold_hits);
        return CONF_FAIL;
    }

    int rebuild_fail = 0, pcache_hits = 0;
    double base_rss = 0.0, mid_rss = 0.0;
    int base_rss_sampled = 0, mid_rss_sampled = 0;
    for (int it = 0; it < 22; it++) {
        if (it == 2) { base_rss = conf_rss_mb(); base_rss_sampled = 1; }
        if (it == 12) { mid_rss = conf_rss_mb(); mid_rss_sampled = 1; }
        VkExtent2D e = (it & 1) ? (VkExtent2D){96, 54} : (VkExtent2D){64, 64};
        if (!fg_smoke_outs_alloc(&outs, e)) { rebuild_fail++; break; }
        lsfg_chain *rc = lsfg_chain_new(&mods, e, 0.5f, outs.img, outs.view);
        if (!rc) {
            fg_smoke_outs_free(&outs);
            rebuild_fail++;
            break;
        }
        if (!lsfg_chain_dummy_active(rc) || lsfg_chain_slab_count(rc) > 8) rebuild_fail++;
        if (lsfg_chain_pcache_hits(rc) == 1) pcache_hits++;
        lsfg_chain_free(rc);
        fg_smoke_outs_free(&outs);
    }
    double end_rss = conf_rss_mb();
    double plateau_rss = mid_rss - base_rss;
    double slope_rss = end_rss - mid_rss;
    double rss_delta = end_rss - base_rss;
    out->rss_delta_mb = rss_delta;
    out->plateau_rss_mb = plateau_rss;
    out->slope_rss_mb = slope_rss;
    out->pcache_hits = pcache_hits;
    out->rebuild_fail = rebuild_fail;
    out->metrics_mask |= CM_PCACHE_HITS | CM_REBUILD_FAIL;
    if (base_rss_sampled) out->metrics_mask |= CM_RSS_DELTA_MB;
    if (base_rss_sampled && mid_rss_sampled) out->metrics_mask |= CM_PLATEAU_RSS_MB | CM_SLOPE_RSS_MB;

    lsfg_chain_set_force_dummy(g_conf_force_no_null_desc ? 1 : -1);
    lsfg_chain_destroy_cache();
    if (pfn_destroy_cp) pfn_destroy_cp(V.dev, cpool, NULL);

    if (rebuild_fail || pcache_hits != 22 || slope_rss > 2.0 || rss_delta > 12.0) {
        snprintf(out->detail, sizeof out->detail, "rebuild_fail=%d pcache_hits=%d/22 rss_delta=%.2f MiB plateau=%.2f MiB slope=%.2f MiB",
                 rebuild_fail, pcache_hits, rss_delta, plateau_rss, slope_rss);
        return CONF_FAIL;
    }
    snprintf(out->detail, sizeof out->detail, "native=%d dummy=%d slabs=%d pcache_hits=22/22 rss_delta=%.2f MiB slope=%.2f MiB",
             native_tested, dummy_ok, slabs, rss_delta, slope_rss);
    return CONF_PASS;
#endif
}

// The checks that draw through the replay and read every texel back, judged in Rust (conf_draw.rs), which says what each needs
static conf_status_t conf_draws(conf_res_t *out, uint32_t which) {
    if (!ensure_vka(out)) return CONF_SKIP;
    static vka_shlib lib;
    size_t size;
    const uint8_t *image = pn_vkb_conf_library(DMSH_CHAIN, DMSH_VK_CHAIN, &size);
    if (!vka_shlib_check(&lib, image, size, DMSH_CHAIN, DMSH_VK_CHAIN, NULL, NULL, out->detail, sizeof out->detail)) return CONF_FAIL;
    PnVkbConfDraws need = pn_vkb_conf_draws(which);
    conf_pool_t pool; prog_t prog[2] = {0}; tex_t tex[3] = {0}; uint64_t progs[2] = {0}, texs[3] = {0};
    int made = conf_pool_create(&pool, need.bytes, "conformance draws");
    for (int i = 0; i < 2 && need.shaders[i][0]; i++) {
        vka_progsh shaders = {.sh = {vka_shader_make(&lib, need.shaders[i][0]), vka_shader_make(&lib, need.shaders[i][1])}};
        made &= shaders.sh[0] && shaders.sh[1];
        prog[i] = (prog_t){.magic = MAGIC('P', 'R', 'O', 'G'), .nstage = 2, .serial = nvn_new_serial()};
        vka_prog_put(prog[i].serial, &shaders);
        progs[i] = (uintptr_t)&prog[i];
    }
    for (int i = 0; i < 3 && made && need.tex[i].format; i++) {
        tex[i] = (tex_t){.magic = MAGIC('T', 'E', 'X', 0), .mem = pool.base + need.tex[i].at, .serial = nvn_new_serial()};
        tex[i].d = (nvn_texdesc){.target = need.tex[i].target, .format = need.tex[i].format, .flags = NVN_TEXTURE_FLAGS_COMPRESSIBLE, .width = need.tex[i].size[0], .height = need.tex[i].size[1], .depth = need.tex[i].size[2], .levels = 1};
        nvn_tex_layout(&tex[i].d, 0, &tex[i].L);
        gpb_tex_init(&tex[i]);
        texs[i] = (uintptr_t)&tex[i];
    }
    PnVkbConfHost host = conf_host();
    vka_draw_force(1);
    conf_status_t st = (conf_status_t)pn_vkb_conf_draw(which, made, &out->bad_count, &host, texs, progs, pool.base, out->detail, sizeof out->detail);
    vka_draw_force(0);
    out->metrics_mask |= CM_BAD_COUNT;
    conf_host_end(&host);
    for (int i = 0; i < 2; i++) if (progs[i]) gpb_prog_release(&prog[i]);
    for (int i = 0; i < 3; i++) if (texs[i]) gpb_tex_release(&tex[i]);
    conf_pool_destroy(&pool);
    return st;
}
static conf_status_t run_tex_layers(ANativeWindow *w, conf_res_t *out) { (void)w; return conf_draws(out, PN_CONF_DRAW_LAYERS); }
static conf_status_t run_tex_lone_rt(ANativeWindow *w, conf_res_t *out) { (void)w; return conf_draws(out, PN_CONF_DRAW_LONE); }
static conf_status_t run_gfx_depth_equal(ANativeWindow *w, conf_res_t *out) { (void)w; return conf_draws(out, PN_CONF_DRAW_EQUAL); }
static conf_status_t run_pipe_bake_once(ANativeWindow *w, conf_res_t *out) { (void)w; return conf_draws(out, PN_CONF_DRAW_BAKE); }

static long conf_proc_kb(const char *path, const char *key) {
    FILE *f = fopen(path, "r");
    if (!f) return -1;
    char line[128];
    size_t klen = strlen(key);
    long kb = -1;
    while (fgets(line, sizeof line, f)) {
        if (!strncmp(line, key, klen)) {
            long val = 0;
            if (sscanf(line + klen, "%ld", &val) == 1) kb = val;
            break;
        }
    }
    fclose(f);
    return kb;
}

static long conf_meminfo_mb(const char *key) {
    long kb = conf_proc_kb("/proc/meminfo", key);
    return kb >= 0 ? kb / 1024L : -1;
}

static double conf_rss_hwm_mb(void) {
    long kb = conf_proc_kb("/proc/self/status", "VmHWM:");
    return kb >= 0 ? (double)kb / 1024.0 : conf_rss_mb();
}

static void conf_read_soc(char *out, size_t cap) {
    if (!out || !cap) return;
    out[0] = 0;
    const char *env_soc = getenv("NX_CONF_SOC");
    if (env_soc && *env_soc) {
        snprintf(out, cap, "%s", env_soc);
        return;
    }
    char prop[PROP_VALUE_MAX] = "";
    if (__system_property_get("ro.soc.model", prop) > 0 && prop[0]) {
        snprintf(out, cap, "%s", prop);
        return;
    }
    if (__system_property_get("ro.board.platform", prop) > 0 && prop[0]) {
        snprintf(out, cap, "%s", prop);
        return;
    }
    snprintf(out, cap, "unknown");
}

static long conf_env_long(const char *k, long def) {
    const char *v = getenv(k);
    if (!v || !*v) return def;
    char *end = NULL;
    long parsed = strtol(v, &end, 10);
    return (end && end != v) ? parsed : def;
}

static double conf_env_double(const char *k, double def) {
    const char *v = getenv(k);
    if (!v || !*v) return def;
    char *end = NULL;
    double parsed = strtod(v, &end);
    return (end && end != v && isfinite(parsed)) ? parsed : def;
}

static void conf_env_str(const char *k, const char *def, char *out, size_t cap) {
    const char *v = getenv(k);
    snprintf(out, cap, "%s", (v && *v) ? v : def);
}

static int conf_battery_pct(void) {
    long env_pct = conf_env_long("NX_CONF_BATTERY_PCT", -999);
    if (env_pct >= 0 && env_pct <= 100) return (int)env_pct;
    long long v = -1;
    if (conf_read_long("/sys/class/power_supply/battery/capacity", &v) && v >= 0 && v <= 100) {
        return (int)v;
    }
    return -1;
}

static int conf_battery_charging(void) {
    long env_ch = conf_env_long("NX_CONF_CHARGING", -1);
    if (env_ch == 0 || env_ch == 1) return (int)env_ch;
    FILE *f = fopen("/sys/class/power_supply/battery/status", "r");
    if (!f) return 0;
    char st[32] = "";
    if (!fgets(st, sizeof st, f)) st[0] = 0;
    fclose(f);
    return (!strncmp(st, "Charging", 8) || !strncmp(st, "Full", 4)) ? 1 : 0;
}

// queue.waits: a game's waits between its queues, through the replay worker (conf_submit.rs); buf.fill: its buffer clears (conf_fill.rs)
static conf_status_t conf_in_pool(conf_res_t *out, size_t bytes, bool (*check)(const PnVkbConfHost *, uint8_t *, char *, size_t)) {
    conf_pool_t pool;
    snprintf(out->detail, sizeof out->detail, "no pool");
    if (!conf_pool_create(&pool, bytes, "conformance check")) return CONF_FAIL;
    memset(pool.base, 0, pool.size);
    PnVkbConfHost host = conf_host();
    out->bad_count = !check(&host, pool.base, out->detail, sizeof out->detail);
    out->metrics_mask |= CM_BAD_COUNT;
    conf_host_end(&host);
    conf_pool_destroy(&pool);
    return out->bad_count ? CONF_FAIL : CONF_PASS;
}
static conf_status_t run_queue_waits(ANativeWindow *w, conf_res_t *out) {
    (void)w;
    if (!ensure_vka(out)) return CONF_SKIP;
    snprintf(out->detail, sizeof out->detail, "no replay worker");
    if (!vka_worker_on()) return CONF_SKIP;
    pn_nvn_rec_note_waits();   // as recording a wait does
    return conf_in_pool(out, PN_CONF_WAITS_BYTES, pn_vkb_conf_waits);
}
static conf_status_t run_buf_fill(ANativeWindow *w, conf_res_t *out) { (void)w; return ensure_vka(out) ? conf_in_pool(out, PN_CONF_FILL_BYTES, pn_vkb_conf_fills) : CONF_SKIP; }

static const conf_scenario_t k_scenarios[] = {
    {"hal.probe",     1, "hal",         "Vulkan HAL capabilities, backend selection, memory strategy, formats, subgroups, limits", run_hal_probe},
    {"hal.adaptive",  1, "hal",         "Adaptive HAL device tier, per-format BCn mask, and thermal/memory hysteresis",          run_hal_adaptive},
    {"mem.alias",     1, "memory",      "Placed/ExportedAlias/Mapped guest pool CPU<->GPU coherency and readback",              run_mem_alias},
    {"mem.leak_10k",  1, "memory",      "10,000-cycle pool & texture alloc/free RSS and placed-memory leak check",               run_mem_leak_10k},
    {"tex.rgba_bcn",  1, "textures",    "RGBA8 exact upload/draw/readback + BC1-BC7 capability & transcode/native draw check",   run_tex_rgba_bcn},
    {"tex.bcn_copy",  1, "textures",    "Buffer -> texture copies of BC1/BC3 blocks: row stride, sub-region, mip clamp, GPU-written sources", run_tex_bcn_copy},
    {"tex.rt_linger", 1, "textures",    "Rapid render-target create/draw/linger/destroy stress without OOM or stale alias",        run_tex_rt_linger},
    {"rg.coalesce",   1, "rendergraph", "Single RenderPass coalescing across 4 draws + 3 in-pass barriers via vka_rp_stats()",   run_rg_coalesce},
    {"perf.soak",     1, "perf",        "Synthetic 1,000-draw-call/frame loop measuring frame ms, FPS, RSS drift, temp delta",   run_perf_soak},
    {"fg.chain_smoke",1, "perf",        "LSFG chain dummy-descriptor 1x1 fallback, slab pooling, pcache reuse & rebuild RSS",    run_fg_chain_smoke},
    {"gfx.clear.readback", 1, "textures", "Full and scissored RGBA8 colour clear with texel readback (self-test clear/readback check)", run_gfx_clear_readback},
    {"tex.layers",    1, "textures",    "One draw fills the 32 planes of a colour table: a vertex shader that selects the layer it draws into", run_tex_layers},
    {"queue.waits",   1, "queues",      "Waits between queues: consumers submitted before their producers, the CPU as producer, and none", run_queue_waits},
    {"buf.fill",      1, "memory",      "Buffer clears of 11 sizes at 12 places: every word arrives and none beside it changes",  run_buf_fill},
    {"tex.lone_rt",   1, "textures",    "Passes into one R11G11B10F, RGBA32F or RG8 image without a depth buffer, every texel",  run_tex_lone_rt},
    {"gfx.depth_equal", 1, "pipelines", "The same triangles from two vertex shaders, the second time where the depth is EQUAL",  run_gfx_depth_equal},
    {"hal.watchdog",  1, "hal",         "Stall watchdog: an injected stall in each blocking call kind is named in its dump within the threshold and one check period", run_hal_watchdog},
    {"pipe.bake_once", 1, "pipelines",  "One BC3 render target drawn once through its RGBA32UI shadow with a cold pipeline, every block",  run_pipe_bake_once},
};

static int filter_matches(const char *filter, const char *id) {
    if (!filter || !*filter) return 1;
    size_t n = strlen(filter);
    return !strcmp(filter, id) || !strncmp(id, filter, n);
}

typedef struct { char *p; int n, at, truncated; } jbuf_t;
static void jput(jbuf_t *b, const char *fmt, ...) {
    if (b->truncated || !b->p || b->n <= 0 || b->at >= b->n) {
        b->truncated = 1;
        return;
    }
    va_list ap; va_start(ap, fmt);
    int w = vsnprintf(b->p + b->at, (size_t)(b->n - b->at), fmt, ap);
    va_end(ap);
    if (w < 0) {
        b->truncated = 1;
        return;
    }
    if (w >= b->n - b->at) {
        b->at = b->n - 1;
        b->p[b->at] = 0;
        b->truncated = 1;
    } else {
        b->at += w;
    }
}
static void jstr_esc(jbuf_t *b, const char *s) {
    jput(b, "\"");
    if (s) {
        for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
            unsigned char c = *p;
            if (c == '"' || c == '\\') jput(b, "\\%c", c);
            else if (c == '\n') jput(b, "\\n");
            else if (c == '\r') jput(b, "\\r");
            else if (c == '\t') jput(b, "\\t");
            else if (c < 0x20) jput(b, "\\u%04x", c);
            else jput(b, "%c", c);
        }
    }
    jput(b, "\"");
}

#define JM_ITEM(b, first, ...) do { if (!(first)) jput((b), ", "); (first) = 0; jput((b), __VA_ARGS__); } while (0)

static void jmetrics(jbuf_t *b, const char *id, const conf_res_t *r) {
    uint64_t m = r->metrics_mask;
    int first = 1;
    jput(b, ", \"metrics\": {");
    if (!strcmp(id, "mem.alias")) {
        if (m & CM_PASS1_OK) JM_ITEM(b, first, "\"pass1_ok\": %d", r->pass1_ok);
        if (m & CM_PASS2_OK) JM_ITEM(b, first, "\"pass2_ok\": %d", r->pass2_ok);
    } else if (!strcmp(id, "mem.leak_10k")) {
        if (m & CM_CYCLES) JM_ITEM(b, first, "\"cycles\": %d", r->cycles);
        if (m & CM_RSS_DELTA_MB) JM_ITEM(b, first, "\"rss_delta_mb\": %.3f", r->rss_delta_mb);
        if (m & CM_PLACED_DELTA_B) JM_ITEM(b, first, "\"placed_delta_b\": %lld", r->placed_delta_b);
    } else if (!strcmp(id, "tex.rgba_bcn")) {
        if (m & CM_RGBA8_OK) JM_ITEM(b, first, "\"rgba8_ok\": %d", r->rgba8_ok);
        if (m & CM_BCN_NATIVE_COUNT) JM_ITEM(b, first, "\"bcn_native_count\": %d", r->bcn_native_count);
        if (m & CM_BCN_SW_FALLBACK) JM_ITEM(b, first, "\"bcn_sw_fallback\": %d", r->bcn_sw_fallback);
        if (m & CM_BC1_MAX_DIFF) JM_ITEM(b, first, "\"bc1_max_diff\": %d", r->bc1_max_diff);
    } else if (!strcmp(id, "tex.bcn_copy")) {
        if (m & CM_BCN_COPY_MAX_DIFF) JM_ITEM(b, first, "\"bcn_copy_max_diff\": %d", r->bcn_copy_max_diff);
        if (m & CM_SLOW_PATH_WAITS) JM_ITEM(b, first, "\"slow_path_waits\": %d", r->slow_path_waits);
        if (m & CM_MIRROR_OK) JM_ITEM(b, first, "\"mirror_ok\": %d", r->mirror_ok);
    } else if (!strcmp(id, "hal.watchdog")) {
        if (m & CM_WD_NAMED) JM_ITEM(b, first, "\"wd_named\": %d", r->wd_named);
        if (m & CM_WD_MAX_AGE_MS) JM_ITEM(b, first, "\"wd_max_age_ms\": %d", r->wd_max_age_ms);
        if (m & CM_WD_CRUMB_OK) JM_ITEM(b, first, "\"wd_crumb_ok\": %d", r->wd_crumb_ok);
    } else if (!strcmp(id, "tex.layers") || !strcmp(id, "queue.waits") || !strcmp(id, "buf.fill") || !strcmp(id, "tex.lone_rt") || !strcmp(id, "gfx.depth_equal") || !strcmp(id, "pipe.bake_once")) {
        if (m & CM_BAD_COUNT) JM_ITEM(b, first, "\"bad_count\": %d", r->bad_count);
        if (!strcmp(id, "pipe.bake_once") && (m & CM_BAD_COUNT) && pn_vkb_conf_cold_miss() >= 0) JM_ITEM(b, first, "\"cold_miss\": %d", pn_vkb_conf_cold_miss());
    } else if (!strcmp(id, "tex.rt_linger")) {
        if (m & CM_ITERATIONS) JM_ITEM(b, first, "\"iterations\": %d", r->iterations);
        if (m & CM_BAD_COUNT) JM_ITEM(b, first, "\"bad_count\": %d", r->bad_count);
        if (m & CM_RSS_DELTA_MB) JM_ITEM(b, first, "\"rss_delta_mb\": %.3f", r->rss_delta_mb);
    } else if (!strcmp(id, "gfx.clear.readback")) {
        if (m & CM_FULL_PX_DIFF) JM_ITEM(b, first, "\"full_px_diff\": %d", r->full_px_diff);
        if (m & CM_SCISSOR_PX_DIFF) JM_ITEM(b, first, "\"scissor_px_diff\": %d", r->scissor_px_diff);
        if (m & CM_READBACK_OK) JM_ITEM(b, first, "\"readback_ok\": %d", r->readback_ok);
    } else if (!strcmp(id, "rg.coalesce")) {
        if (m & CM_RP_DELTA) JM_ITEM(b, first, "\"rp_delta\": %llu", (unsigned long long)r->rp_delta);
        if (m & CM_BAR_FULL_DELTA) JM_ITEM(b, first, "\"bar_full_delta\": %llu", (unsigned long long)r->bar_full_delta);
        if (m & CM_BAR_SCOPED_DELTA) JM_ITEM(b, first, "\"bar_scoped_delta\": %llu", (unsigned long long)r->bar_scoped_delta);
        if (m & CM_BAR_KEPT_DELTA) JM_ITEM(b, first, "\"bar_kept_delta\": %llu", (unsigned long long)r->bar_kept_delta);
        if (m & CM_BAR_KEEP_ON) JM_ITEM(b, first, "\"bar_keep_on\": %d", r->bar_keep_on);
        if (m & CM_PIXEL_OK) JM_ITEM(b, first, "\"pixel_ok\": %d", r->pixel_ok);
    } else if (!strcmp(id, "perf.soak")) {
        if (m & CM_FRAMES) JM_ITEM(b, first, "\"frames\": %d", r->frames);
        if (m & CM_FPS_AVG) JM_ITEM(b, first, "\"fps_avg\": %.2f", r->fps_avg);
        if (m & CM_CPU_FRAME_MS) JM_ITEM(b, first, "\"cpu_frame_ms\": %.3f", r->cpu_frame_ms);
        if (m & CM_GPU_FRAME_MS) JM_ITEM(b, first, "\"gpu_frame_ms\": %.3f", r->gpu_frame_ms);
        if (m & CM_POWER_W_AVG) JM_ITEM(b, first, "\"power_w_avg\": %.3f", r->power_w_avg);
        if (m & CM_TEMP_DELTA_C) JM_ITEM(b, first, "\"temp_delta_c\": %.2f", r->temp_delta_c);
        if (m & CM_RSS_DELTA_MB) JM_ITEM(b, first, "\"rss_delta_mb\": %.3f", r->rss_delta_mb);
        if (m & CM_WARMUP_RSS_MB) JM_ITEM(b, first, "\"warmup_rss_mb\": %.3f", r->warmup_rss_mb);
        if (m & CM_PLATEAU_RSS_MB) JM_ITEM(b, first, "\"plateau_rss_mb\": %.3f", r->plateau_rss_mb);
        if (m & CM_SLOPE_RSS_MB) JM_ITEM(b, first, "\"slope_rss_mb\": %.3f", r->slope_rss_mb);
        if (m & CM_TIMED_OUT) JM_ITEM(b, first, "\"timed_out\": %d", r->timed_out);
    } else if (!strcmp(id, "fg.chain_smoke")) {
        if (m & CM_NATIVE_TESTED) JM_ITEM(b, first, "\"native_tested\": %d", r->native_tested);
        if (m & CM_DUMMY_OK) JM_ITEM(b, first, "\"dummy_ok\": %d", r->dummy_ok);
        if (m & CM_SLABS) JM_ITEM(b, first, "\"slabs\": %d", r->slabs);
        if (m & CM_PCACHE_HITS) JM_ITEM(b, first, "\"pcache_hits\": %d", r->pcache_hits);
        if (m & CM_REBUILD_FAIL) JM_ITEM(b, first, "\"rebuild_fail\": %d", r->rebuild_fail);
        if (m & CM_RSS_DELTA_MB) JM_ITEM(b, first, "\"rss_delta_mb\": %.3f", r->rss_delta_mb);
        if (m & CM_PLATEAU_RSS_MB) JM_ITEM(b, first, "\"plateau_rss_mb\": %.3f", r->plateau_rss_mb);
        if (m & CM_SLOPE_RSS_MB) JM_ITEM(b, first, "\"slope_rss_mb\": %.3f", r->slope_rss_mb);
    }
    jput(b, "}");
}

__attribute__((visibility("default"))) int nxhost_vk_conformance(ANativeWindow *w, const char *filter, const char *json_out) {
    if (w) nxhost_set_window(w);

    uint64_t suite_t0 = conf_mono_ns();
    // Always capture HAL probe first (before any vka_init()) so Vulkan 1.1/1.2 and non-placed devices still emit driver_profile
    g_hal_rc = nxhost_vk_hal_probe(g_hal_json, sizeof g_hal_json);

    long ram_total_mb = conf_meminfo_mb("MemTotal:");
    long ram_available_start_mb = conf_meminfo_mb("MemAvailable:");
    long swap_total_mb = conf_meminfo_mb("SwapTotal:");
    long memory_class_mb = conf_env_long("NX_CONF_MEMORY_CLASS_MB", -1);
    long large_memory_class_mb = conf_env_long("NX_CONF_LARGE_MEMORY_CLASS_MB", -1);
    int low_ram_device = (int)conf_env_long("NX_CONF_LOW_RAM_DEVICE", 0);
    char thermal_status_start[32] = "";
    conf_env_str("NX_CONF_THERMAL_STATUS", "unknown", thermal_status_start, sizeof thermal_status_start);
    int battery_pct = conf_battery_pct();
    int battery_charging = conf_battery_charging();
    double refresh_hz = conf_env_double("NX_CONF_REFRESH_HZ", 0.0);
    char soc_model[64] = "";
    conf_read_soc(soc_model, sizeof soc_model);

    size_t nscen = sizeof k_scenarios / sizeof *k_scenarios;
    conf_res_t *results = calloc(nscen, sizeof *results);
    conf_status_t *statuses = calloc(nscen, sizeof *statuses);
    double *durations = calloc(nscen, sizeof *durations);
    int *ran = calloc(nscen, sizeof *ran);
    if (!results || !statuses || !durations || !ran) {
        free(results); free(statuses); free(durations); free(ran);
        return -1;
    }

    int passed = 0, passed_fallback = 0, failed = 0, skipped = 0;
    int has_perf = 0;
    conf_res_t perf_summary = {0};

    for (size_t i = 0; i < nscen; i++) {
        if (!filter_matches(filter, k_scenarios[i].id)) continue;
        ran[i] = 1;
        double rss_before = conf_rss_mb();
        uint64_t t0 = conf_mono_ns();
        conf_status_t raw_st = k_scenarios[i].run(w, &results[i]);
        durations[i] = (double)(conf_mono_ns() - t0) / 1e6;
        double rss_after = conf_rss_mb();
        double rss_hwm = conf_rss_hwm_mb();
        results[i].rss_peak_mb = fmax(rss_hwm, fmax(rss_before, rss_after));
        results[i].mem_available_end_mb = conf_meminfo_mb("MemAvailable:");

        if (!results[i].path[0]) {
            if (!strcmp(k_scenarios[i].id, "hal.probe")) {
                snprintf(results[i].path, sizeof results[i].path, "native");
                results[i].simulated = 0;
            } else if (!strcmp(k_scenarios[i].id, "tex.rgba_bcn")) {
                int fb = (g_conf_force_bcn_fallback || (vka_ok() && vka_hal_bcn_fallback())) ? 1 : 0;
                snprintf(results[i].path, sizeof results[i].path, "%s", fb ? "bcn_transcode" : "native");
                results[i].simulated = (g_conf_force_bcn_fallback || g_conf_force_shadow) ? 1 : 0;
            } else if (!strcmp(k_scenarios[i].id, "fg.chain_smoke")) {
                int dum = (g_conf_force_no_null_desc || !V.null_desc) ? 1 : 0;
                snprintf(results[i].path, sizeof results[i].path, "%s", dum ? "dummy_desc" : "native");
                results[i].simulated = g_conf_force_no_null_desc ? 1 : 0;
            } else {
                const char *mem_name = vka_ok() ? vka_hal_mem_name() : "";
                if (g_conf_force_shadow || !strcmp(mem_name, "ShadowBufferPool")) {
                    snprintf(results[i].path, sizeof results[i].path, "shadow");
                    results[i].simulated = g_conf_force_shadow ? 1 : 0;
                } else if (!strcmp(mem_name, "PlacedMap")) {
                    snprintf(results[i].path, sizeof results[i].path, "placed");
                    results[i].simulated = 0;
                } else if (!strcmp(mem_name, "ExportedAlias")) {
                    snprintf(results[i].path, sizeof results[i].path, "aliased");
                    results[i].simulated = 0;
                } else {
                    snprintf(results[i].path, sizeof results[i].path, "native");
                    results[i].simulated = 0;
                }
            }
        }
        int is_fallback_path = (!strcmp(results[i].path, "shadow") ||
                                !strcmp(results[i].path, "bcn_transcode") ||
                                !strcmp(results[i].path, "dummy_desc"));
        statuses[i] = (raw_st == CONF_PASS && is_fallback_path) ? CONF_PASS_FALLBACK : raw_st;

        const char *st = statuses[i] == CONF_PASS ? "PASS" :
                         statuses[i] == CONF_PASS_FALLBACK ? "PASS-FALLBACK" :
                         statuses[i] == CONF_SKIP ? "SKIP" : "FAIL";
        if (statuses[i] == CONF_PASS) passed++;
        else if (statuses[i] == CONF_PASS_FALLBACK) { passed++; passed_fallback++; }
        else if (statuses[i] == CONF_SKIP) skipped++;
        else failed++;
        if (results[i].has_perf_metrics) { has_perf = 1; perf_summary = results[i]; }
        VLOG("conformance: %-14s %-13s path=%s sim=%d (%.1f ms) %s",
             k_scenarios[i].id, st, results[i].path, results[i].simulated, durations[i], results[i].detail);
    }

    double total_sec = (double)(conf_mono_ns() - suite_t0) / 1e9;

    char gpu_vendor[32] = "", gpu_renderer[128] = "", driver_name[128] = "", driver_ver[32] = "";
    char selected_backend[64] = "", memory_strategy[64] = "";
    pn_vkb_conf_text(g_hal_json, "vendor_id", gpu_vendor, sizeof gpu_vendor);
    pn_vkb_conf_text(g_hal_json, "gpu_name", gpu_renderer, sizeof gpu_renderer);
    pn_vkb_conf_text(g_hal_json, "driver_name", driver_name, sizeof driver_name);
    pn_vkb_conf_text(g_hal_json, "driver_version", driver_ver, sizeof driver_ver);
    pn_vkb_conf_text(g_hal_json, "selected_backend", selected_backend, sizeof selected_backend);
    pn_vkb_conf_text(g_hal_json, "memory_strategy", memory_strategy, sizeof memory_strategy);
    if (vka_ok()) {
        snprintf(selected_backend, sizeof selected_backend, "%s", vka_hal_backend_name());
        snprintf(memory_strategy, sizeof memory_strategy, "%s", vka_hal_mem_name());
    } else if (g_conf_force_shadow) snprintf(memory_strategy, sizeof memory_strategy, "ShadowBufferPool");
    int driver_id = pn_vkb_conf_number(g_hal_json, "driver_id", 0);

    const char *app_ver = getenv("DM_APP_VERSION");
    if (!app_ver || !*app_ver) app_ver = getenv("NX_APP_VERSION");
    if (!app_ver || !*app_ver) app_ver = "unknown";
    char commit[64] = "";
    plat_build_commit(commit, sizeof commit);
    if (!*commit) {
        const char *nc = getenv("NX_COMMIT");
        if (nc && *nc) snprintf(commit, sizeof commit, "%s", nc);
        else snprintf(commit, sizeof commit, "unknown");
    }
    char dev_model[128] = "";
    plat_device_model(dev_model, sizeof dev_model);
    int android_api = android_get_device_api_level();

    int jcap = 262144;
    char *jmem = malloc((size_t)jcap);
    if (!jmem) { free(results); free(statuses); free(durations); free(ran); return -1; }
    jbuf_t jb = {jmem, jcap, 0, 0};
    jput(&jb, "{\n");
    jput(&jb, "  \"format\": \"peanuts-conformance/2\",\n");
    jput(&jb, "  \"app_version\": "); jstr_esc(&jb, app_ver); jput(&jb, ",\n");
    jput(&jb, "  \"commit\": "); jstr_esc(&jb, commit); jput(&jb, ",\n");
    jput(&jb, "  \"filter\": "); jstr_esc(&jb, filter ? filter : ""); jput(&jb, ",\n");
    jput(&jb, "  \"platform\": \"android\",\n");
    jput(&jb, "  \"arch\": "); jstr_esc(&jb, pn_vkb_conf_arch()); jput(&jb, ",\n");
    jput(&jb, "  \"vulkan_impl\": "); jstr_esc(&jb, vka_hal_vulkan_impl(driver_id)); jput(&jb, ",\n");
    jput(&jb, "  \"device\": {\n");
    jput(&jb, "    \"model\": "); jstr_esc(&jb, dev_model); jput(&jb, ",\n");
    jput(&jb, "    \"soc\": "); jstr_esc(&jb, soc_model); jput(&jb, ",\n");
    jput(&jb, "    \"android_api\": %d,\n", android_api);
    jput(&jb, "    \"gpu_vendor\": "); jstr_esc(&jb, gpu_vendor); jput(&jb, ",\n");
    jput(&jb, "    \"gpu_renderer\": "); jstr_esc(&jb, gpu_renderer); jput(&jb, ",\n");
    jput(&jb, "    \"driver_name\": "); jstr_esc(&jb, driver_name); jput(&jb, ",\n");
    jput(&jb, "    \"driver_version\": "); jstr_esc(&jb, driver_ver); jput(&jb, ",\n");
    jput(&jb, "    \"driver_id\": %d,\n", driver_id);
    jput(&jb, "    \"selected_backend\": "); jstr_esc(&jb, selected_backend); jput(&jb, ",\n");
    jput(&jb, "    \"memory_strategy\": "); jstr_esc(&jb, memory_strategy); jput(&jb, ",\n");
    jput(&jb, "    \"ram_total_mb\": %ld,\n", ram_total_mb);
    jput(&jb, "    \"ram_available_start_mb\": %ld,\n", ram_available_start_mb);
    jput(&jb, "    \"swap_total_mb\": %ld,\n", swap_total_mb);
    jput(&jb, "    \"memory_class_mb\": %ld,\n", memory_class_mb);
    jput(&jb, "    \"large_memory_class_mb\": %ld,\n", large_memory_class_mb);
    jput(&jb, "    \"low_ram_device\": %s,\n", low_ram_device ? "true" : "false");
    jput(&jb, "    \"thermal_status_start\": "); jstr_esc(&jb, thermal_status_start); jput(&jb, ",\n");
    jput(&jb, "    \"battery_pct\": %d,\n", battery_pct);
    jput(&jb, "    \"charging\": %s,\n", battery_charging ? "true" : "false");
    jput(&jb, "    \"refresh_hz\": %.2f\n", refresh_hz);
    jput(&jb, "  },\n");
    jput(&jb, "  \"simulation\": {\n");
    jput(&jb, "    \"force_shadow\": %s,\n", g_conf_force_shadow ? "true" : "false");
    jput(&jb, "    \"force_bcn_fallback\": %s,\n", g_conf_force_bcn_fallback ? "true" : "false");
    jput(&jb, "    \"force_no_null_desc\": %s,\n", g_conf_force_no_null_desc ? "true" : "false");
    jput(&jb, "    \"bcn_fallback_active\": %s\n", (vka_ok() && vka_hal_bcn_fallback()) ? "true" : "false");
    jput(&jb, "  },\n");
    const char *dp = (g_hal_rc >= 0 && g_hal_json[0] == '{') ? g_hal_json : "{}", *mk = "\n  \"memory_strategy\": \"", *ms = memory_strategy[0] ? strstr(dp, mk) : NULL, *me = ms ? ms + strlen(mk) : NULL;
    while (me && *me && *me != '"') me += (*me == '\\' && me[1]) ? 2 : 1;
    jput(&jb, "  \"driver_profile\": "); if (me && *me == '"') { jput(&jb, "%.*s", (int)(ms + strlen(mk) - 1 - dp), dp); jstr_esc(&jb, memory_strategy); jput(&jb, "%s,\n", me + 1); } else jput(&jb, "%s,\n", dp);
    jput(&jb, "  \"summary\": {\n");
    jput(&jb, "    \"passed\": %d,\n", passed);
    jput(&jb, "    \"passed_fallback\": %d,\n", passed_fallback);
    jput(&jb, "    \"failed\": %d,\n", failed);
    jput(&jb, "    \"skipped\": %d,\n", skipped);
    jput(&jb, "    \"duration_sec\": %.3f\n", total_sec);
    jput(&jb, "  },\n");
    if (has_perf) {
        jput(&jb, "  \"perf_micro_soak\": {\n");
        jput(&jb, "    \"fps_avg\": %.2f,\n", perf_summary.fps_avg);
        jput(&jb, "    \"cpu_frame_ms\": %.3f,\n", perf_summary.cpu_frame_ms);
        jput(&jb, "    \"gpu_frame_ms\": %.3f,\n", perf_summary.gpu_frame_ms);
        jput(&jb, "    \"power_w_avg\": %.3f,\n", perf_summary.power_w_avg);
        jput(&jb, "    \"temp_delta_c\": %.2f,\n", perf_summary.temp_delta_c);
        jput(&jb, "    \"rss_delta_mb\": %.3f\n", perf_summary.rss_delta_mb);
        jput(&jb, "  },\n");
    } else {
        jput(&jb, "  \"perf_micro_soak\": null,\n");
    }
    jput(&jb, "  \"results\": [\n");
    int first = 1;
    for (size_t i = 0; i < nscen; i++) {
        if (!ran[i]) continue;
        const char *st = statuses[i] == CONF_PASS ? "PASS" :
                         statuses[i] == CONF_PASS_FALLBACK ? "PASS-FALLBACK" :
                         statuses[i] == CONF_SKIP ? "SKIP" : "FAIL";
        jput(&jb, "%s    {\"id\": ", first ? "" : ",\n");
        jstr_esc(&jb, k_scenarios[i].id);
        jput(&jb, ", \"version\": %d", k_scenarios[i].version);
        jput(&jb, ", \"category\": "); jstr_esc(&jb, k_scenarios[i].category);
        jput(&jb, ", \"status\": \"%s\", \"path\": ", st);
        jstr_esc(&jb, results[i].path);
        jput(&jb, ", \"simulated\": %s, \"ms\": %.2f, \"rss_peak_mb\": %.2f, \"mem_available_end_mb\": %ld, \"detail\": ",
             results[i].simulated ? "true" : "false", durations[i], results[i].rss_peak_mb, results[i].mem_available_end_mb);
        jstr_esc(&jb, results[i].detail);
        if (results[i].has_rp_metrics) {
            jput(&jb, ", \"rp_delta\": %llu, \"bar_full_delta\": %llu, \"bar_scoped_delta\": %llu, \"bar_kept_delta\": %llu",
                 (unsigned long long)results[i].rp_delta, (unsigned long long)results[i].bar_full_delta,
                 (unsigned long long)results[i].bar_scoped_delta, (unsigned long long)results[i].bar_kept_delta);
        }
        jmetrics(&jb, k_scenarios[i].id, &results[i]);
        jput(&jb, "}");
        first = 0;
    }
    jput(&jb, "\n  ]\n}\n");

    if (jb.truncated) {
        VRED("conformance: JSON report truncated (capacity %d)", jcap);
        free(jmem);
        free(results); free(statuses); free(durations); free(ran);
        return -1;
    }

    if (json_out && *json_out) {
        FILE *f = fopen(json_out, "wb");
        if (!f) {
            VRED("conformance: cannot write report %s", json_out);
            free(jmem);
            free(results); free(statuses); free(durations); free(ran);
            return -1;
        }
        size_t written = fwrite(jmem, 1, (size_t)jb.at, f);
        int close_rc = fclose(f);
        if (written != (size_t)jb.at || close_rc != 0) {
            VRED("conformance: failed writing report %s", json_out);
            free(jmem);
            free(results); free(statuses); free(durations); free(ran);
            return -1;
        }
        VLOG("conformance: wrote report to %s (%d bytes)", json_out, jb.at);
    } else {
        fwrite(jmem, 1, (size_t)jb.at, stdout);
        fflush(stdout);
    }
    free(jmem);

    VLOG("conformance: summary passed=%d failed=%d skipped=%d duration=%.2fs", passed, failed, skipped, total_sec);
    free(results); free(statuses); free(durations); free(ran);
    return failed;
}

__attribute__((visibility("default"))) int nxhost_conformance_run(
    const char *filter, const char *out_json_path,
    int force_shadow, int force_bcn_fallback, int force_no_null_desc) {
    g_conf_force_shadow = force_shadow ? 1 : 0;
    g_conf_force_bcn_fallback = force_bcn_fallback ? 1 : 0;
    g_conf_force_no_null_desc = force_no_null_desc ? 1 : 0;
    setenv("DM_VK_FORCE_SHADOW", g_conf_force_shadow ? "1" : "0", 1);
    setenv("DM_VK_FORCE_BCN_FALLBACK", g_conf_force_bcn_fallback ? "1" : "0", 1);
    setenv("DM_VK_FORCE_NO_NULL_DESC", g_conf_force_no_null_desc ? "1" : "0", 1);
    if (vka_ok()) {
        vka_hal_reapply_overrides(g_conf_force_shadow, g_conf_force_bcn_fallback);
    }
#ifdef NX_LSFG
    lsfg_chain_set_force_dummy(g_conf_force_no_null_desc ? 1 : -1);
#endif
    return nxhost_vk_conformance(NULL, filter, out_json_path);
}
#endif
