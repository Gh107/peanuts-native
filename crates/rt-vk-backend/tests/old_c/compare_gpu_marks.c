// SPDX-License-Identifier: GPL-3.0-only
// The queries of DM_VK_GPUPROF in Rust (src/diag/gpu_marks.rs) against the C they were (old_gpu_marks.h): a random replay over a made-up driver, which writes down every call the
// driver and the replay get with its values, every answer and every log line. tests/test_gpu_marks_old_c.py builds this twice, with -DOLD_C and with how vka.h and vka_exec.c
// call the Rust (GP_CALLS, GP_INSTALL), runs both for each set of switches and drivers, and compares what they wrote. The overlap statistics are the Rust's on both sides.
// Only they ask for timed frames here: the recorder of DM_NVN_TAIL_RELEASE (src/tail.rs) is not driven, so a frame timed for it alone is not compared.
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan_core.h>
#include "pn_engine_config.h"
#include "pn_vk_backend.h"

static uint64_t seed;
static uint32_t rnd(uint32_t n) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return (uint32_t)(seed >> 33) % n; }
#define N(v) ((unsigned long long)(uintptr_t)(v))
#define VLOG(...) (printf("[vk] " __VA_ARGS__), putchar('\n'))
#define VRED(...) (printf("[RED] vk: " __VA_ARGS__), putchar('\n'))

// ---------- the driver
enum { NO_WRITE, NO_RESET, NO_RESULTS, NO_CREATE, NO_POOL, NO_PERIOD, BAD_PERIOD, DRIVERS = 16 };   // the rest have timestamps
static int driver;
static uint64_t gpu_time;
static void VKAPI_CALL d_write(VkCommandBuffer cb, VkPipelineStageFlagBits stage, VkQueryPool pool, uint32_t i) { printf("write %llx %x %llx %u\n", N(cb), (unsigned)stage, N(pool), i); }
static void VKAPI_CALL d_reset(VkCommandBuffer cb, VkQueryPool pool, uint32_t first, uint32_t n) { printf("reset %llx %llx %u %u\n", N(cb), N(pool), first, n); }
static VkResult VKAPI_CALL d_results(VkDevice dev, VkQueryPool pool, uint32_t first, uint32_t n, size_t size, void *out, VkDeviceSize stride, VkQueryResultFlags flags) {
    VkResult r = rnd(6) ? VK_SUCCESS : rnd(2) ? VK_NOT_READY : VK_ERROR_DEVICE_LOST;
    printf("results %llx %llx %u %u %zu %llu %x: %d\n", N(dev), N(pool), first, n, size, (unsigned long long)stride, (unsigned)flags, (int)r);
    uint64_t *t = out;
    for (uint32_t i = 0; i < n; i++) t[i] = gpu_time += rnd(4) ? rnd(100000) : 0;
    return r;
}
static VkResult VKAPI_CALL d_create(VkDevice dev, const VkQueryPoolCreateInfo *i, const VkAllocationCallbacks *a, VkQueryPool *out) {
    printf("create %llx: %d %d %x %d %u %x %d\n", N(dev), (int)i->sType, i->pNext == NULL, (unsigned)i->flags, (int)i->queryType, i->queryCount, (unsigned)i->pipelineStatistics, a == NULL);
    if (driver == NO_POOL) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    *out = (VkQueryPool)(uintptr_t)0x9900;
    return VK_SUCCESS;
}
static PFN_vkVoidFunction VKAPI_CALL d_proc(VkDevice dev, const char *name) {
    printf("proc %llx %s\n", N(dev), name);
    if (!strcmp(name, "vkCmdWriteTimestamp")) return driver == NO_WRITE ? NULL : (PFN_vkVoidFunction)d_write;
    if (!strcmp(name, "vkCmdResetQueryPool")) return driver == NO_RESET ? NULL : (PFN_vkVoidFunction)d_reset;
    if (!strcmp(name, "vkGetQueryPoolResults")) return driver == NO_RESULTS ? NULL : (PFN_vkVoidFunction)d_results;
    if (!strcmp(name, "vkCreateQueryPool")) return driver == NO_CREATE ? NULL : (PFN_vkVoidFunction)d_create;
    return NULL;
}
static struct { PFN_vkGetDeviceProcAddr vkGetDeviceProcAddr; } vk = {d_proc};
static struct { VkDevice dev; VkPhysicalDeviceProperties props; } V;

// ---------- the replay
uint32_t g_diag; int g_vattr_clear;
static struct PnLiveControls live; static int no_live;
static uint64_t draws, ops, done_to, frame_now; uint64_t vka_n_rp;
struct PnLiveControls *vka_rt_live(void) { puts("live"); return no_live ? NULL : &live; }
const struct PnEngineConfig *vka_rt_cfg(void) { return NULL; }
uint64_t vka_rt_debug_flags(void) { puts("flags"); return no_live ? 0 : atomic_load_explicit(&live.debug_flags, memory_order_relaxed); }
uint64_t vka_done(void) { puts("done"); return done_to; }
void vka_enc_sync(void) { puts("sync"); }
void vka_draw_stats(uint64_t *d, uint64_t *skipped, uint64_t *dispatches, uint64_t *pipelines) {
    puts("draws");
    if (d) *d = draws;
    if (skipped) *skipped = 1;
    if (dispatches) *dispatches = 2;
    if (pipelines) *pipelines = 0;
}
void vka_exec_counts(uint64_t *o, uint64_t *subs, uint64_t *rec) { puts("counts"); *o = ops; *subs = 3; *rec = 4; }
static void line_log(const char *line) { VLOG("%s", line); }
static void line_red(const char *line) { VRED("%s", line); }
static uint64_t sub_frame(void) { return frame_now; }
static void none(void) { puts("[RED] a callback the profile has no use for"); }
#ifdef OLD_C
#include "old_gpu_marks.h"
static int sub_begin(VkCommandBuffer cb, uint64_t frame) { vka_gp_sub_begin(cb, frame); return vka_gp_split(); }
static void install(void) {}
#else
#include GP_CALLS
static int sub_begin(VkCommandBuffer cb, uint64_t frame) { return vka_gp_sub_begin(cb, frame); }
static void install(void) {
#include GP_INSTALL
}
#endif
static void set_up(void) {   // as vka_exec.c exec_setup
    PnVkbExecHost h = {.cfg = vka_rt_cfg, .live = vka_rt_live, .log = line_log, .red = line_red, .red_repeat = (void *)none, .now = (void *)none, .guest_now = (void *)none, .store = (void *)none,
                       .event = (void *)none, .zero_counters = (void *)none, .report_times = (void *)none, .floor_done = (void *)none, .floor_span = (void *)none, .sync_log = (void *)none,
                       .shadow_on = (void *)none, .shadow_done = (void *)none};
    PnVkbExecDevice d = {.device = V.dev, .proc_addr = (PnVkbFn)vk.vkGetDeviceProcAddr};
    pn_vkb_exec_host(&h);
    pn_vkb_exec_device(&d);
    install();
}

// ---------- a random run
static void set_flag(uint64_t flag, int on) {
    uint64_t f = atomic_load_explicit(&live.debug_flags, memory_order_relaxed);
    atomic_store_explicit(&live.debug_flags, on ? f | flag : f & ~flag, memory_order_relaxed);
}
static void switches(int set) {
    static const int every[] = {1, 0, 2, 7, 1, 3, -4, 1}, split[] = {0, 1, 0, 3, -2, 0, 8, 0};
    int s = set % 8, other = set / 8 % 4;
    atomic_store_explicit(&live.gpuprof_every, every[s], memory_order_relaxed);
    atomic_store_explicit(&live.gpuprof_split, split[(s + other) % 8], memory_order_relaxed);
    atomic_store_explicit(&live.gpuprof_list, other != 1, memory_order_relaxed);
    set_flag(PN_DBG_GPUPROF, other != 3);   // 3: off, unless the overlap statistics want frames timed
    set_flag(PN_DBG_GPUPROF_LIST, s & 1);
    atomic_store_explicit(&live.nvn_overlap_stats, other == 3 ? 6 + 6 * s : s == 5 ? 12 : 0, memory_order_relaxed);
    atomic_store_explicit(&live.nvn_tail_release, set % 5 == 4, memory_order_relaxed);
}
int main(int argc, char **argv) {
    int set = argc > 1 ? atoi(argv[1]) : 0;
    static const float periods[] = {1.0f, 52.083332f, 38.461538f, 0.5f};
    static const char *const files[] = {"vka_draw.c", "vka_exec.c", "part end", "fsr3-pass", "vka_tex.c"};
    static const char *const passes[] = {"", "1280x720x1 c0:37 d:126C", "64x64x6 c0:97C", "2048x2048x4 d:124",
                                         "a description that is longer than the room a mark has for it, so that it has to end early: c0:37 c1:37 c2:37 c3:37 c4:37 c5:37 c6:37"};
    static VkCommandBuffer cbs[5];
    seed = 88172645463325252ull + 977 * (uint64_t)set;
    for (int i = 0; i < 5; i++) cbs[i] = (VkCommandBuffer)(uintptr_t)(0x100 * (i + 1));
    driver = set < 32 ? DRIVERS - 1 : (set - 32) % 8;   // the first 32: each set of switches with timestamps
    V.dev = (VkDevice)(uintptr_t)0x7700;
    V.props.limits.timestampPeriod = driver == NO_PERIOD ? 0.0f : driver == BAD_PERIOD ? -1.0f : periods[set % 4];
    pn_live_controls_init(&live);
    switches(set);
    static PnVkbDiagHost diag = {.cfg = vka_rt_cfg, .live = vka_rt_live, .frame = sub_frame, .sub_frame = sub_frame, .log = line_log, .red = line_red, .done = vka_done, .released = vka_done};
    uint64_t frame = rnd(3), fence = 0;
    int sent = set % 3 == 0, long_frame = set % 8 ? -1 : 40 + (int)rnd(20);   // long_frame: more marks than the pool has room for
    set_up();
    for (int sub = 0; sub < 300; sub++) {
        VkCommandBuffer cb = cbs[rnd(4)];
        printf("submission %d of frame %llu\n", sub, (unsigned long long)frame);
        if (sub > 150 && !rnd(12)) switches((int)rnd(32));
        no_live = set % 7 == 6 && sub < 30;   // the switches are not read yet
        frame_now = frame;
        if (sent) vka_gp_sub_frame(frame);
        if (sub == 220) { sent = 1; vka_gp_sub_frame(frame); }
        done_to = rnd(4) ? fence - (fence ? rnd(2) : 0) : done_to;
        int split = sub_begin(cb, sent ? frame + 1000 : frame);
        printf("split %d, active %d\n", split, vka_gp_active != 0);
        if (!sub) pn_vkb_diag_init(&diag);
        g_diag = pn_vkb_diag_begin();
        int steps = sub == long_frame ? 20000 : (int)rnd(rnd(5) ? 12 : 90);
        for (int i = 0; i < steps; i++) {
            uint32_t what = rnd(12), a = rnd(9), b = rnd(5), c = rnd(100000);
            if (sub == long_frame && what > 9) what = 0;
            switch (what) {
            case 0: case 1: case 2: case 3: vka_gp_mark(cb, files[b], (int)rnd(300)); break;
            case 4: vka_n_rp++; vka_gp_pass(passes[b]); break;
            case 5: case 6: case 7: draws++; vka_gp_note(rnd(4) ? 'v' : 'm', 0x100 + a, rnd(3) ? 0x200 + b : 0, c); break;
            case 8: vka_gp_note('c', 0x300 + a, 0, c); break;
            case 9: ops++; break;
            case 10: vka_gp_mark(cbs[4], files[b], (int)a); break;   // another thread's command buffer
            default: if (!rnd(3)) { cb = cbs[rnd(4)]; vka_gp_part(cb); } break;
            }
            if (g_diag & PN_VKB_DIAG_OVERLAP) {
                uint64_t at = 0x1000 * (uint64_t)rnd(64);
                if (!rnd(3)) pn_vkb_overlap_op(rnd(3));
                if (!rnd(4)) pn_vkb_overlap_read(PN_VKB_READ_INDIRECT, at, 256);
            }
        }
        if (rnd(40)) vka_gp_commit(rnd(30) ? cb : cbs[4], ++fence);
        if (g_diag & PN_VKB_DIAG_OVERLAP) pn_vkb_overlap_queued(fence);
        if (rnd(3)) { if (g_diag & PN_VKB_DIAG_OVERLAP) pn_vkb_overlap_present(); frame += rnd(15) ? 1 : 2 + rnd(9); }
        if (!rnd(120)) frame = frame > 20 ? frame - 20 : 0;   // a replay that starts again
    }
    return 0;
}
