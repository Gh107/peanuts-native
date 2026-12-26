// GPU time by step (DM_VK_GPUPROF=n, live): one frame in every n (n >= 1) gets a GPU timestamp after each full barrier the replay records (vka_barrier) and at the start of
// each submission and of each part of one (vka_exec.c chunk). Every full barrier waits for all earlier work, so the time between two timestamps is the GPU time of what was
// recorded between them: one render pass, or the clears / copies / uploads of one op. Once the frame's last submission is done the log gets one "gpu prof" block:
// the frame's GPU time by kind (passes, dispatches, transfers, barriers with nothing between them) and the steps that cost most, each with the recording site of the barrier that
// ended it (file:line), the draws in it and the pass's attachments. Gaps between submissions and parts (the GPU waiting for recording) are left out.
// Each step also names what ran in it (vka_gp_note from vka_draw / vka_dispatch): vertex, mesh and compute counts and the most used shaders (geometry key / pixel key,
// with their draws or workgroups); a "by compute shader" line sums the dispatch steps' time by compute shader key (every dispatch ends in a full barrier: its own step).
// It costs a stall per profiled frame (timestamps), nothing when off (one cached switch read per submission).
// DM_VK_GPUPROF_SPLIT=n (live, 0 = off): in the profiled frame only, a render pass is ended after every n draws (vka_exec.c chunk_check) and the next draw opens it again over
// the same targets (loadOp LOAD, as DM_VK_CHUNK_PASS does), so each step holds n draws (one with n = 1) and the frame's draws get a GPU time each. A pass cannot be timed
// inside on a tiler (its draws run bin by bin), so this is the per-draw split. Each split adds the pass's load and store (and on a tiler a binning pass) to its step: the
// report takes the cheapest step of each pass shape as that overhead (the floor) and gives each draw key its time above it ("gpu prof split:" lines, by vertex / pixel
// key pair and by pixel key). The profiled frame then costs far more than the others (thousands of passes); its relative split is what counts
#include "vka.h"
#include "../../include/pn_vk_backend.h"
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define GPROF_DBG(mask) (__builtin_expect((vka_rt_debug_flags() & (uint64_t)(mask)) != 0, 0))
#define GPROF_LIVE_BOOL(field, def) \
    ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? (atomic_load_explicit(&l_->field, memory_order_relaxed) ? 1 : 0) : (int)(def); })
#define GPROF_LIVE_I32(field, def) \
    ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? (int)atomic_load_explicit(&l_->field, memory_order_relaxed) : (int)(def); })
#else
#define GPROF_DBG(mask) (0)
#define GPROF_LIVE_BOOL(field, def) ((int)(def))
#define GPROF_LIVE_I32(field, def) ((int)(def))
#endif
#include <string.h>

enum { NQ = 8192 };   // NQ: room for DM_VK_GPUPROF_SPLIT=1 over a frame of ~4,000 draws
static PnVkbGpMark g_m[NQ]; static int g_n;
static VkQueryPool g_qp; static int g_ok = -1; static double g_tick_ns;
static PFN_vkCmdWriteTimestamp g_write; static PFN_vkCmdResetQueryPool g_reset; static PFN_vkGetQueryPoolResults g_get;
static int g_state;                     // 0 idle, 1 recording the profiled frame, 2 waiting for its last fence
static uint64_t g_frame, g_last_frame, g_fence; static VkCommandBuffer g_cb;
static char g_pass[PN_VKB_GP_DESC]; static int g_pass_new;   // the last pass opened (vka_gp_pass), taken by the next mark
static uint64_t g_sub_frame; static int g_sub_frame_set;
int vka_gp_active;                      // marks are taken (read by vka_barrier)
static int g_split;                     // DM_VK_GPUPROF_SPLIT of the profiled frame
static uint32_t g_span;                 // frames timed in one go: 1, or as many as DM_NVN_OVERLAP_STATS or DM_NVN_TAIL_RELEASE asks for
static int g_quiet;                     // ... for which nothing is logged here
int vka_gp_split(void) { return vka_gp_active ? g_split : 0; }
static PnVkbGpStep g_w;                 // what the open step recorded so far
void vka_gp_note(char k, uint64_t key, uint64_t pkey, uint64_t work) {
    if (!vka_gp_active) return;
    pn_vkb_gp_note(&g_w, k, key, pkey, work);
}
void vka_gp_sub_frame(uint64_t f) { g_sub_frame = f; g_sub_frame_set = 1; }   // the replay worker: the game frame of the submission it replays next
static int init(void) {
    if (g_ok >= 0) return g_ok;
    g_ok = 0;
    g_write = (PFN_vkCmdWriteTimestamp)vk.vkGetDeviceProcAddr(V.dev, "vkCmdWriteTimestamp"); g_reset = (PFN_vkCmdResetQueryPool)vk.vkGetDeviceProcAddr(V.dev, "vkCmdResetQueryPool");
    g_get = (PFN_vkGetQueryPoolResults)vk.vkGetDeviceProcAddr(V.dev, "vkGetQueryPoolResults");
    PFN_vkCreateQueryPool create = (PFN_vkCreateQueryPool)vk.vkGetDeviceProcAddr(V.dev, "vkCreateQueryPool");
    VkQueryPoolCreateInfo ci = {VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = NQ};
    if (!g_write || !g_reset || !g_get || !create || create(V.dev, &ci, NULL, &g_qp) || V.props.limits.timestampPeriod <= 0) { VRED("gpu prof: no timestamp query pool"); return 0; }
    g_tick_ns = V.props.limits.timestampPeriod; g_ok = 1;
    return 1;
}
static void mark(VkCommandBuffer cb, int kind, const char *file, int line) {
    if (g_n >= NQ) return;
    PnVkbGpMark *m = &g_m[g_n]; m->file = file; m->line = line; m->kind = kind;
    uint64_t sk, di, pi; vka_draw_stats(&m->draws, &sk, &di, &pi); (void)sk; (void)di; (void)pi;
    extern uint64_t vka_n_rp; m->passes = vka_n_rp; uint64_t subs, rec; vka_exec_counts(&m->ops, &subs, &rec);
    if (g_pass_new) { memcpy(m->desc, g_pass, sizeof g_pass); g_pass_new = 0; } else m->desc[0] = 0;
    m->w = g_w; memset(&g_w, 0, sizeof g_w);
    vka_enc_sync();
    g_write(cb, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, g_qp, (uint32_t)g_n);
    if (g_diag & PN_VKB_DIAG_ACCESS) pn_vkb_overlap_stamp((uint32_t)g_n, (uint32_t)kind);
    g_n++;
}
void vka_gp_mark(VkCommandBuffer cb, const char *file, int line) { if (cb == g_cb) mark(cb, PN_VKB_GP_BARRIER, file, line); }
void vka_gp_pass(const char *desc) { if (vka_gp_active) { snprintf(g_pass, sizeof g_pass, "%s", desc); g_pass_new = 1; } }
void vka_gp_part(VkCommandBuffer cb) { if (!vka_gp_active) return; g_cb = cb; mark(cb, PN_VKB_GP_PART, "part", 0); }

static void log_line(const char *line) { VLOG("%s", line); }
static void report(void) {
    static uint64_t t[NQ];
    if (g_get(V.dev, g_qp, 0, (uint32_t)g_n, sizeof t, t, 8, VK_QUERY_RESULT_64_BIT)) { VLOG("gpu prof: frame %llu: results not ready", (unsigned long long)g_frame); return; }
    if (g_diag & PN_VKB_DIAG_ACCESS) pn_vkb_overlap_times(t, (size_t)g_n, g_tick_ns);
    if (g_quiet) return;
    PnVkbGpFrame f = {.frame = g_frame, .tick_ns = g_tick_ns, .split = g_split};
    f.list = GPROF_DBG(PN_DBG_GPUPROF_LIST) && GPROF_LIVE_BOOL(gpuprof_list, 0);   // every step in order
    pn_vkb_gp_report(&f, g_m, t, (size_t)g_n, log_line);
}
// gpb_sub_begin, after the command buffer begins: arms the profile at a new frame, reports a finished one
void vka_gp_sub_begin(VkCommandBuffer cb, uint64_t frame) {
    if (g_sub_frame_set) frame = g_sub_frame;
    if (g_state == 2 && vka_done() >= g_fence) { report(); g_state = 0; }
    if (g_state == 1 && frame - g_frame >= g_span) { g_state = 2; vka_gp_active = 0; g_cb = VK_NULL_HANDLE; }
    if (g_state == 2 && vka_done() >= g_fence) { report(); g_state = 0; }
    if (g_state == 0) {
        int every = GPROF_DBG(PN_DBG_GPUPROF) ? GPROF_LIVE_I32(gpuprof_every, 0) : 0;
        g_span = g_diag & PN_VKB_DIAG_ACCESS ? pn_vkb_overlap_span(frame) : 0;
        g_quiet = g_span != 0;
        if (!g_quiet) g_span = 1;
        if ((!g_quiet && (every <= 0 || frame == g_frame || (g_last_frame && frame < g_last_frame + (uint64_t)every))) || !init()) return;
        g_state = 1; g_frame = g_last_frame = frame; g_n = 0; vka_gp_active = 1; g_pass_new = 0; memset(&g_w, 0, sizeof g_w);
        g_split = g_quiet ? 0 : GPROF_LIVE_I32(gpuprof_split, 0); if (g_split < 0) g_split = 0;
        g_reset(cb, g_qp, 0, NQ);
    }
    if (g_state == 1) { g_cb = cb; mark(cb, PN_VKB_GP_SUBMISSION, "submission", 0); }
}
void vka_gp_commit(VkCommandBuffer cb, uint64_t fence) { if (g_state == 1 && cb == g_cb) { mark(cb, PN_VKB_GP_COMMIT, "commit", 0); g_fence = fence; } }
