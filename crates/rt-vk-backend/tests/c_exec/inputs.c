// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Submissions with queries, timestamps, reports and events on a GPU of its own making; generate.py puts the C of vka_exec.c in. src/exec/reference.rs
// does the same steps in Rust and has to see the same calls.
#define _GNU_SOURCE
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan_core.h>

static uint64_t g_sum = 0xcbf29ce484222325ull;
static void hash(uint64_t v) { g_sum = (g_sum ^ v) * 0x100000001b3ull; g_sum ^= g_sum >> 29; }
static void line(const char *f, ...) {
    char b[600]; va_list a; va_start(a, f); int n = vsnprintf(b, sizeof b, f, a); va_end(a);
    hash(0x11); for (int i = 0; i < n; i++) hash((uint8_t)b[i]);
    if (getenv("LINES")) fprintf(stderr, "%s\n", b);
}
#define VLOG(...) line("[vk] " __VA_ARGS__)
#define VRED(...) line("[RED] vk: " __VA_ARGS__)
#define VRED_ONCE(...) do { static int once; if (!once++) VRED(__VA_ARGS__); } while (0)
static uint64_t g_seed;
static uint32_t rnd(uint32_t n) { g_seed ^= g_seed << 13; g_seed ^= g_seed >> 7; g_seed ^= g_seed << 17; return (uint32_t)(g_seed >> 33) % n; }

// ---------- what differs between the runs
static struct { int occlusion, device, host_reset, precise, valid_bits, zero, sysmem, fb_loop, turnip, partlog; unsigned fails; const char *ts; } C;
#define EXEC_CFG_BOOL(f, d) (C.occlusion)
#define EXEC_LIVE_U32(f, d) ((uint32_t)C.sysmem)
#define EXEC_LIVE_BOOL(f, d) (C.partlog)
#define EXEC_DBG(m) 1
#define EXEC_STR(i) (C.ts)
#define DM_GAME_RENDER_COND (C.zero)
#define DM_GAME_GPU_TS_SEGMENT 0
#define vka_hal_defaults() (&(struct { int oq_sysmem; }){C.turnip})

// ---------- the GPU
enum { POOLS = 4, QUERIES = 17000 };
static struct { uint64_t v; int there; } g_q[POOLS][QUERIES];
static int g_pools, g_error; static uint64_t g_gpu_clock = 1000, g_gpu_seed = 88172645463325252ull;
static uint32_t gpu_rnd(uint32_t n) { g_gpu_seed ^= g_gpu_seed << 13; g_gpu_seed ^= g_gpu_seed >> 7; g_gpu_seed ^= g_gpu_seed << 17; return (uint32_t)(g_gpu_seed >> 33) % n; }
#define AT(pool) ((int)(uintptr_t)(pool) - 0x100)
static VkResult f_create(VkDevice d, const VkQueryPoolCreateInfo *ci, const void *al, VkQueryPool *p) {
    hash(1); hash(ci->sType); hash(ci->queryType); hash(ci->queryCount);
    if (C.fails >> g_pools & 1) { g_pools++; return -1; }
    *p = (VkQueryPool)(uintptr_t)(0x100 + g_pools++); return 0;
}
static void reset(int k, uint64_t cb, VkQueryPool p, uint32_t q, uint32_t n) { hash(k); hash(cb); hash((uintptr_t)p); hash(q); hash(n); for (uint32_t i = q; i < q + n; i++) g_q[AT(p)][i].v = g_q[AT(p)][i].there = 0; }
static void f_reset(VkDevice d, VkQueryPool p, uint32_t q, uint32_t n) { reset(2, 0, p, q, n); }
static void f_cmd_reset(VkCommandBuffer cb, VkQueryPool p, uint32_t q, uint32_t n) { reset(3, (uintptr_t)cb, p, q, n); }
static void f_time(VkCommandBuffer cb, VkPipelineStageFlagBits st, VkQueryPool p, uint32_t q) {
    hash(4); hash((uintptr_t)cb); hash(st); hash((uintptr_t)p); hash(q);
    g_gpu_clock += gpu_rnd(2000) ? gpu_rnd(90000) : 6000000; g_q[AT(p)][q].v = g_gpu_clock; g_q[AT(p)][q].there = gpu_rnd(40) != 0;
}
static void f_begin(VkCommandBuffer cb, VkQueryPool p, uint32_t q, VkQueryControlFlags f) { hash(5); hash((uintptr_t)cb); hash((uintptr_t)p); hash(q); hash(f); }
static void f_end(VkCommandBuffer cb, VkQueryPool p, uint32_t q) { hash(6); hash((uintptr_t)cb); hash((uintptr_t)p); hash(q); g_q[AT(p)][q].v = gpu_rnd(3) ? gpu_rnd(5000) : 0; g_q[AT(p)][q].there = gpu_rnd(9) != 0; }
static VkResult f_get(VkDevice d, VkQueryPool p, uint32_t q, uint32_t n, size_t size, void *out, VkDeviceSize stride, VkQueryResultFlags f) {
    hash(7); hash((uintptr_t)p); hash(q); hash(n); hash(size >= n * stride - 8); hash(stride); hash(f);
    if (g_error) return -4;
    int r = 0;
    for (uint32_t i = 0; i < n; i++) {
        uint64_t *o = (uint64_t *)((char *)out + i * stride);
        if (g_q[AT(p)][q + i].there) o[0] = g_q[AT(p)][q + i].v; else r = 1;
        if (f & VK_QUERY_RESULT_WITH_AVAILABILITY_BIT) o[1] = g_q[AT(p)][q + i].there;
    }
    return r;
}
static PFN_vkVoidFunction f_proc(VkDevice d, const char *n) {
    return (PFN_vkVoidFunction)(!strcmp(n, "vkCreateQueryPool") ? (void *)f_create : !strcmp(n, "vkResetQueryPool") ? (void *)f_reset : !strcmp(n, "vkGetQueryPoolResults") ? (void *)f_get
                                : !strcmp(n, "vkCmdResetQueryPool") ? (void *)f_cmd_reset : !strcmp(n, "vkCmdWriteTimestamp") ? (void *)f_time : NULL);
}
static void f_features(VkPhysicalDevice d, VkPhysicalDeviceFeatures2 *f) { f->features.occlusionQueryPrecise = C.precise; ((VkPhysicalDeviceVulkan12Features *)f->pNext)->hostQueryReset = C.host_reset; }
static void f_families(VkPhysicalDevice d, uint32_t *n, VkQueueFamilyProperties *p) { *n = 1; if (p) p->timestampValidBits = C.valid_bits; }
static struct {
    PFN_vkGetPhysicalDeviceFeatures2 vkGetPhysicalDeviceFeatures2; PFN_vkGetDeviceProcAddr vkGetDeviceProcAddr; PFN_vkGetPhysicalDeviceQueueFamilyProperties vkGetPhysicalDeviceQueueFamilyProperties;
    PFN_vkCmdBeginQuery vkCmdBeginQuery; PFN_vkCmdEndQuery vkCmdEndQuery;
} vk = {f_features, f_proc, f_families, f_begin, f_end};
static struct { VkDevice dev; VkPhysicalDevice pd; uint32_t qf; int fb_loop; struct { struct { float timestampPeriod; } limits; } props; } V;

// ---------- the replay around it
typedef struct { int32_t kind; uint32_t mode, v, type; uint64_t addr, q0, q1; } PnVkbEffect;
typedef PnVkbEffect pop;
enum { NSLOT = 8, NCHUNK = 32, OP_NONE };
enum { NVN_COUNTER_TYPE_TIMESTAMP = 0, NVN_COUNTER_TYPE_SAMPLES_PASSED = 1, NVN_COUNTER_TYPE_TIMESTAMP_TOP = 16, NVN_EVENT_SIGNAL_MODE_ADD = 1, PN_VKB_EFFECT_DONE = 10, PN_VKB_DIAG_ACCESS = 0, PN_RG_END_QUERY = 0, QT_LAND = 0 };
#define PN_DBG_PARTLOG 1
typedef struct { bool segment; const char *from; } PnGpuTsMode;
typedef struct { uint64_t busy, longest; uint32_t which; } PnVkbPartTimes;
typedef struct { const void *effects; size_t count; const uint64_t *times; size_t time_count; uint64_t latest; double ns_per_tick; uint64_t done_ns; uint32_t per_slot; bool segments; } PnVkbTsLog;
typedef struct { void (*store)(uint64_t, const void *, size_t); void (*event)(const pop *); void (*report)(uint64_t, uint64_t); uint64_t (*ticks)(uint32_t, uint32_t); } PnVkbGuest;
static pop *g_post; static int g_npost, g_postcap; static uint32_t g_diag;
static VkCommandBuffer g_cb;
static uint64_t g_frame, g_job_frame, g_n_sub, g_clock = 5000000, g_guest = 77000000; static int g_job_frame_set;
static _Atomic uint64_t g_fstart[64], g_fstart_f[64], g_rc_done;
static _Atomic int vka_synclog_n;
#define g_synclog vka_synclog_n
static uint64_t g_mem[64], g_done, g_skips;
static uint64_t now_ns(void) { return g_clock; }
static double ms_now(void) { return (now_ns() % 1000000000000ull) / 1e6; }
static uint64_t guest_ns(void) { return g_guest; }
static uint64_t vka_done(void) { return g_done; }
static int vka_ok(void) { return C.device; }
static void vka_qtrace(int a, uint64_t b, uint64_t c, uint64_t d, uint32_t e, uint32_t f, uint32_t g, uint32_t h, const volatile void *w) {}
static void dm_guest_write_prepare_(void *a, size_t n) { hash(8); hash((uint64_t *)a - g_mem); hash(n); }
#define dm_guest_write_prepare dm_guest_write_prepare_
#define guest_memory
static void vka_floor_done(int n) { hash(9); hash(n); }
static void vka_floor_span(uint64_t f, uint64_t ns) { hash(10); hash(f); hash(ns); }
static void vka_shadow_sync_post(uint64_t f) { hash(12); hash(f); }
static int vka_rp_depth(void *a, void *b) { return 0; }
static void vka_rp_end_why(int c) {}
static void vka_rp_note_ts(void) {}
static void vka_draw_stats(void *a, uint64_t *sk, void *b, void *c) { *sk = g_skips; }
static void pn_vkb_overlap_effect(const pop *o) {}
static uint32_t g_generation;
static bool pn_rg_l6_bind(uint32_t s, uint32_t *g) { *g = ++g_generation; return g_generation % 5 != 0; }
static void pn_rg_l6_complete(uint32_t s, uint32_t g, uint64_t n) { hash(13); hash(s); hash(g); hash(n); }
static void pn_rg_l6_refuse_last(void) {}
static uint64_t pn_sched_gpu_ticks_from_ns(uint64_t ns) { return (uint64_t)((unsigned __int128)ns * 384 / 625); }
static PnGpuTsMode pn_sched_gpu_ts_mode(const char *e, uint32_t p) { return e && *e ? (PnGpuTsMode){!strcmp(e, "segment"), "DM_NVN_GPU_TS"} : (PnGpuTsMode){true, "the host's default"}; }
static PnVkbPartTimes pn_vkb_part_times(const uint64_t *t, uint32_t n) {
    PnVkbPartTimes s = {0}; uint64_t before = 0;
    for (uint32_t i = 0; i < n; i++) {
        uint64_t top = t[2 * i] > before ? t[2 * i] : before, d = t[2 * i + 1] > top ? t[2 * i + 1] - top : 0;
        s.busy += d; if (d > s.longest) { s.longest = d; s.which = i; }
        if (t[2 * i + 1] > before) before = t[2 * i + 1];
    }
    return s;
}
static void pn_vkb_ts_log(const PnVkbTsLog *t) {}
static void pn_vkb_tail_end(pop *o, size_t n, const PnVkbGuest *g, const uint64_t *t, size_t k, uint64_t now, double ns) {}
static uint64_t pn_vkb_tail_release(const void *o, size_t n, const PnVkbGuest *g, uint64_t now, double ns) { return 0; }
static void pn_rg_format_oq_stats(const uint64_t *c, int state, bool precise, uint64_t fly, uint32_t cap, double frames, char *b, size_t n) {
    for (int i = 0; i < 9; i++) hash(c[i]);
    hash((uint32_t)state); hash(precise && state == 1); hash(fly);
}
static struct { uint64_t fence; pop o[2000]; int n; } g_kept[64]; static int g_nkept;
static bool pn_vkb_carry_keep(uint64_t f, const pop *o, size_t n) {
    if (!o || !n) return true;
    if (g_nkept == 64) return false;
    g_kept[g_nkept].fence = f; g_kept[g_nkept].n = (int)n; memcpy(g_kept[g_nkept++].o, o, n * sizeof *o); return true;
}
static size_t pn_vkb_carry_due(uint64_t s) { size_t n = 0; for (int i = 0; i < g_nkept; i++) if (g_kept[i].fence <= s) n += (size_t)g_kept[i].n; return n; }
static void pn_vkb_carry_take(uint64_t s, pop *out) {
    int left = 0;
    for (int i = 0; i < g_nkept; i++) if (g_kept[i].fence <= s) { memcpy(out, g_kept[i].o, (size_t)g_kept[i].n * sizeof *out); out += g_kept[i].n; } else { if (left != i) g_kept[left] = g_kept[i]; left++; }
    g_nkept = left;
}
typedef struct { VkCommandBuffer cb; uint32_t q; uint64_t gate, cut; } part_arg;
static uint64_t gate_take(void) { return 0; }
int nxhost_env_str(const char *key, char *out, size_t n) { return 0; }
static int vka_enc_call(void (*f)(const void *), const void *a, size_t n) { return 0; }
static uint64_t g_gpu_ms_bits(double d) { uint64_t v; memcpy(&v, &d, 8); return v; }

// @EFFECTS@
// @STALL@
// @KEEP@
// @PEEK@
// @CARRY@
static void seg_write(const void *a) { struct { VkCommandBuffer cb; VkPipelineStageFlagBits st; uint32_t q; } w; memcpy(&w, a, sizeof w); qf.write(w.cb, w.st, g_sqp, w.q); }

static void begin(unsigned k) {
// @STARTED@
    g_npost = 0;
    if (!g_cb) return;
// @BEGIN@
}
static void next_part(unsigned k) {
    VkCommandBuffer next = g_cb;
    parts_peek(k);
// @PART@
    if (pe.q != UINT32_MAX) qf.write(pe.cb, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, g_qp, pe.q);
    if (pb.q != UINT32_MAX) qf.write(pb.cb, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, g_qp, pb.q);
    hash(part);
}
static void report(uint64_t t, uint64_t ad) {
    unsigned g_unused = 0;
// @REPORT@
}
static pop *commit(uint64_t fence, uint64_t signal, int *count, int *others) {
// @TAKE@
    *count = n; *others = n != own;
    return ops;
}
static void end(unsigned k) {
// @END@
}
static void hang(unsigned k) {
// @HANG@
}

// ---------- the submissions
static struct { uint64_t fence; pop *ops; int n; } g_queue[4096]; static int g_nqueue;
static void complete(uint64_t to) {   // the completion thread: every submission up to the fence
    int i = 0;
    for (; i < g_nqueue && g_queue[i].fence <= to; i++) {
        g_guest += rnd(3000000);
        g_error = rnd(60) == 0;
        post_run(g_queue[i].ops, g_queue[i].n);
        g_error = 0;
        g_done = g_queue[i].fence;
    }
    memmove(g_queue, g_queue + i, (size_t)(g_nqueue - i) * sizeof *g_queue); g_nqueue -= i;
    if (g_done < to) g_done = to;
}
int main(int argc, char **argv) {
    int run = atoi(argv[1]); g_seed = 0x9E3779B97F4A7C15ull * (uint64_t)(run + 1);
    C = (typeof(C)){.occlusion = run != 1, .device = run != 2, .host_reset = run != 3, .precise = run & 1, .valid_bits = run != 4 ? 48 : 0, .zero = run >> 1 & 1, .sysmem = run % 3, .fb_loop = run != 7, .turnip = run >> 2 & 1,
                    .partlog = run == 8, .fails = run == 5 ? 1 : run == 6 ? 2 : run == 9 ? 4 : 0, .ts = run == 10 ? "submission" : run == 11 ? "segment" : NULL};
    V.dev = (VkDevice)(uintptr_t)0x77; V.fb_loop = C.fb_loop; V.props.limits.timestampPeriod = 52.083332f;
    uint64_t slot[8] = {0}, fence = 0; g_job_frame_set = 1; g_job_frame = 1; atomic_store(&vka_synclog_n, run == 7);   // (the C took frame 0 for begun when the clock was 0)
    for (int round = 0; round < 3000; round++) {
        unsigned k = (unsigned)round % 8;
        g_clock += rnd(4000000); g_job_frame += rnd(3) == 0;
        g_cb = C.device && rnd(50) ? (VkCommandBuffer)(uintptr_t)(0x1000 + k) : NULL;
        if (g_cb) {
            if (slot[k] > g_done) complete(slot[k]);
            sh_save(k);
            for (unsigned i = 0; i < 8; i++) if (g_slot_ts[i] && slot[i] <= g_done) gpu_slot_done(i);
        }
        int quiet = round % 300 < 20;   // no report or reset: rule L6's draws can be proven
        if (round % 300 == 0) g_oq_count = 0;
        begin(k); g_n_sub++;
        for (int left = (int)rnd(round % 100 == 99 ? 600 : 40); left > 0; left--) switch (rnd(13)) {
        case 0: case 1: case 2: {
            uint64_t sk = g_skips; int skip = rnd(9) == 0;
            if (!g_cb) { if (g_oq_count) g_oq_lost++; break; }
            vka_oq_draw(); g_skips += (uint64_t)skip; oq_lost(sk); break; }
        case 3: vka_oq_pass_end(); if (rnd(50) == 0) vka_oq_sysmem_note(); break;
        case 4: { uint64_t at = (uint64_t)(uintptr_t)&g_mem[2 * rnd(30)]; if (!quiet) report(NVN_COUNTER_TYPE_SAMPLES_PASSED, at); break; }
        case 5: if (rnd(3) == 0 && !quiet) oq_reset(); break;
        case 6: { uint64_t t = rnd(2) ? NVN_COUNTER_TYPE_TIMESTAMP : NVN_COUNTER_TYPE_TIMESTAMP_TOP; report(t, (uint64_t)(uintptr_t)&g_mem[2 * rnd(30)]); break; }
        case 7: { uint32_t m = rnd(2), v = rnd(1000); post((pop){1, m, v, 0, (uint64_t)(uintptr_t)&g_mem[62]}); break; }
        case 8: if (g_cb && rnd(3) == 0) next_part(k); break;
        case 9: if (vka_oq_l6(3, 0)) { int q = vka_oq_l6(0, 0); hash((uint64_t)(int64_t)q); if (q >= 0) vka_oq_l6(1, (uint32_t)q); } break;
        case 10: { uint32_t t = rnd(2); post((pop){3, 0, t, 0, g_job_frame}); break; }
        case 11: { uint64_t f = g_job_frame - rnd(12); hash(g_gpu_ms_bits(gpb_gpu_ms(f))); hash(g_gpu_ms_bits(vka_gpu_span_ms(f))); hash((uint64_t)vka_oq_will_begin()); break; }
        case 12: report(5, (uint64_t)(uintptr_t)&g_mem[2 * rnd(30)]); post((pop){4, 0, 0, 0, g_n_sub}); break;
        }
        int storm = round % 500 >= 250 && round % 500 < 259;   // more queries in flight than the ring holds, more parts and reports than there is room for
        if (storm) {
            for (int i = 0; i < 2500; i++) if (g_cb) { vka_oq_draw(); vka_oq_pass_end(); }
            for (int i = 0; i < 140; i++) report(NVN_COUNTER_TYPE_TIMESTAMP, (uint64_t)(uintptr_t)&g_mem[2 * (i % 30)]);
            for (int i = 0; i < 40; i++) if (g_cb) next_part(k);
        }
        oq_flush();
        uint64_t signal = ++fence; if (g_cb && rnd(6) == 0) signal = 0;
        int n, others; pop *ops = commit(fence, signal, &n, &others); hash((uint64_t)others);
        if (g_cb) {
            end(k); slot[k] = fence;
            if (signal && rnd(4) == 0) { ops = realloc(ops, (size_t)(n + 1) * sizeof *ops); ops[n++] = (pop){7, .addr = fence}; }
        }
        if (signal && !g_cb) { complete(fence - 1); post_run(ops, n); g_done = fence; }
        else if (signal) { g_queue[g_nqueue].fence = signal; g_queue[g_nqueue].ops = ops; g_queue[g_nqueue++].n = n; }
        if (rnd(3) == 0 && g_nqueue && !storm) complete(g_queue[rnd((uint32_t)g_nqueue)].fence);
        if (rnd(200) == 0) { vka_exec_stall_parts(); hang(k); }
        if (round % 300 == 299) {
            char b[8]; oq_stats(b, sizeof b, 1); hash(atomic_load(&g_rc_done));
            for (int i = 0; i < 64; i++) hash(g_mem[i]);
            printf("run %d to %d: %016llx\n", run, round + 1, (unsigned long long)g_sum);
        }
    }
    return 0;
}
