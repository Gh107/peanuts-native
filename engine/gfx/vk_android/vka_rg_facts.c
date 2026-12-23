// PEANUTS: the render graph's plan next to the replay (DM_VK_RG_SHADOW, live, default 0; DM_VK_RG_RULES, the rules it applies). At a submission's first run the
// render graph (crates/rt-rendergraph) lowers its records for B3 and L7. L2 and comparison need the pass plan. The replay reports each pass end's record and cause
// (vka_draw.c vka_rp_end_why), and at the final commit the two are compared per cause (pn_rg_shadow_*). Only the rules change what the replay records. The render
// graph reads the replay through four callbacks, all lookups that make and load nothing: a command segment's bytes, a render-target record's attachments
// (vka_tex_rt_extent; a view format with no Vulkan format is logged once by vka_fmt_of, as the pass would) and a program bind's facts (vka_prog_shaders_peek,
// vka_tf_noted). With both switches off the replay makes no call into the render graph and takes no lock for it: vka_rg_rec is one pointer test per record. The
// replay thread alone calls in here (the render graph refuses other threads). A build without its library (PN_HAS_RT_RENDERGRAPH unset) plans nothing.
#if defined(__ANDROID__)
#include "vka.h"
#include "vka_cmdhandle.h"
#include "vka_hal.h"
#include "vka_tf.h"
#include "../../include/pn_rendergraph.h"
#include "../../include/pn_pso.h"
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define RG_LIVE_ON() ({ struct PnLiveControls *l_ = vka_rt_live(); l_ && atomic_load_explicit(&l_->rg_shadow, memory_order_relaxed); })
// DM_VK_RG_RULES: the rules applied, of those with an apply side in the plan (L2, B3 and its early/target answers, L7, RT_SERIAL_KEEP, L8, CLEAR_KEEP); -1, the default (pn_rg_rules)
#define RG_RULES() ({ struct PnLiveControls *l_ = vka_rt_live(); int32_t r_ = l_ ? atomic_load_explicit(&l_->rg_rules, memory_order_relaxed) : -1; pn_rg_rules(r_) & PN_RG_RULES_APPLIED; })
#else
#define RG_LIVE_ON() 0
#define RG_RULES() 0u
#endif
#include <string.h>

uint32_t *vka_rg_n;
uint32_t vka_rg_at;

#if defined(PN_HAS_RT_RENDERGRAPH) && PN_HAS_RT_RENDERGRAPH
_Static_assert(sizeof(const uint8_t *) == sizeof(uint64_t), "command handles are handed over as 64-bit values");
_Static_assert(offsetof(view_t, base_level) == 2 && offsetof(view_t, format) == 4 && offsetof(view_t, min_layer) == 6 && offsetof(view_t, nlayers) == 8, "the render graph reads a view as 16-bit words");
static PnRenderGraph *g_rg;
static int g_rg_was_on, g_rg_refused, g_ran, g_cmp;   // g_ran: a submission was begun before, which a graph made now has not seen; g_cmp: made to compare (DM_VK_RG_SHADOW); else it gathers what its rules read, and pass ends are not reported
static uint32_t g_rules;   // the rules the render graph was made with
static uint64_t g_sub;     // the submission being replayed, while vka_rg_n is set
static uint64_t g_ndone;   // compared submissions, for the summary line

// ---------- Callbacks (inside pn_rg_shadow_submit only) ----------
// A command segment at addr, NULL for a record the replay would not read (the render graph then plans nothing for the submission). *len: that of a copy
// (ctx: the submission's, rt-nvn record_twin.rs); 0: the render graph walks the segment itself to its END or JUMP, with the replay's bounds
static const uint8_t *seg_cb(void *ctx, uint64_t addr, size_t *len) {
    *len = pn_nvn_twin_len(ctx, addr);
    const uint8_t *p = (const uint8_t *)(uintptr_t)addr;
    return p && !vka_cmd_bad(p) ? p : NULL;
}
// One attachment as the pass begin attaches it (vka_draw.c): a colour target through its view's format when that is a colour format, the depth target in its
// texture's own format when that is a depth or stencil format (the render graph tells the view from the record itself). kind out: that format's vka_fmt kind, -1 when it
// is left out
static void att(const tex_t *t, const view_t *v, int has_v, int depth, PnRgAttachment *a, int *kind) {
    *kind = -1;
    if (!t) return;
    vka_fmt f;
    if (!vka_fmt_of(!depth && has_v && v->set_format ? v->format : t->d.format, &f) || (depth ? f.kind < 3 : f.kind >= 3)) return;
    uint32_t w, h, nl; int r = vka_tex_rt_extent(t, v, has_v, &w, &h, &nl);
    if (r < 0) return;
    if (!r) {   // shortcut: no image yet, so its shape as img_create lays it out (no sparse base level, scaling or 1D rows); the first pass makes the image
        vka_img s; memset(&s, 0, sizeof s);
        int is3d = t->d.target == NVN_TEXTURE_TARGET_3D;
        s.d = t->d; s.w = t->d.width ? t->d.width : 1; s.h = t->d.height ? t->d.height : 1; s.depth = is3d && t->d.depth ? t->d.depth : 1;
        s.layers = is3d || !t->L.layers ? 1 : t->L.layers; s.levels = t->d.levels ? t->d.levels : 1;
        uint32_t lv, l0; vka_img_rt_range(&s, v, has_v, &lv, &l0, &nl);
        if (lv < s.levels) { w = s.w >> lv ? s.w >> lv : 1; h = s.h >> lv ? s.h >> lv : 1; }
    }
    if (!nl) return;
    *a = (PnRgAttachment){.serial = t->serial, .width = w, .height = h, .layers = nl, .channels = vka_fmt_chan_mask(f.view), .present = true};
    *kind = f.kind;
}
static void targets_cb(void *ctx, const void *rec, PnRgTargets *out) {
    (void)ctx;
    const p_set_rt *rt = rec;
    int n = rt->n < 0 ? 0 : rt->n > 8 ? 8 : rt->n, kind;
    out->n_colors = (uint8_t)n;
    for (int i = 0; i <= n; i++) {   // (the pass extent, the smallest attachment's, is the render graph's: RtSet from PnRgTargets)
        PnRgAttachment *a = i < n ? &out->colors[i] : &out->depth;
        if (i < n) att(rt->color[i], &rt->cview[i], rt->has_cview[i], 0, a, &kind);
        else att(rt->depth, &rt->dview, rt->has_dview, 1, a, &kind);
        if (i == n && kind >= 3) { out->depth_aspect = kind == 3 || kind == 5; out->stencil_aspect = kind == 4 || kind == 5; }
    }
}
// A program's serial (0: it has none), and the count its facts hold for: the render graph asks bind_cb again when it moved
static uint64_t prog_cb(void *ctx, uint64_t prog, uint64_t *stamp) { (void)ctx; *stamp = pn_pso_facts_stamp(); return prog ? ((const prog_t *)(uintptr_t)prog)->serial : 0; }
// A BindProgram for NVN stages: the stages it binds as vka_draw.c vka_state_op does, and the program's facts when its shaders were resolved before
static uint32_t bind_cb(void *ctx, uint64_t prog, uint32_t stages, PnRgProgramFacts *out) {
    (void)ctx;
    const prog_t *p = (const prog_t *)(uintptr_t)prog;
    unsigned m = stages;
    if (!p) return m & ~PN_RG_BINDPROG_COMPUTE;
    vka_progsh ps = {0}; int known = p->serial && vka_prog_shaders_peek(p, &ps) && !(ps.bad & VKA_BAD_MISSING);
    if (m & 1) m = pn_rg_bindprog_mask(m, 1, known, known && (ps.sh[0] || (ps.bad & 1)), known && (ps.sh[6] || ps.sh[7] || (ps.bad & 0xc0)));
    else m &= ~PN_RG_BINDPROG_COMPUTE;
    *out = (PnRgProgramFacts){.key = p->serial, .bound = true, .known = known};
    if (!known) return m;
    const vka_shader *fs = ps.sh[1];   // the pixel shader's facts (crates/rt-pso, scanned when its base module was made) and its colour output locations
    PnPsoFsFacts ff;
    if (fs && fs->e && pn_pso_facts_get(fs->key, &ff)) pn_rg_fs_facts(out, ff.discard, ff.sample_mask, ff.depth_write, ff.unbounded_reads, fs->e->fout_mask, fs->fcomp);
    out->pre_frag_quiet = true;   // B3: no shader before the pixel shader reads an image or memory (with B3_BUFFERS: an image) or writes memory
    bool no_img_read = true;      // L8: no stage (including fragment) reads images/textures or writes memory
    for (int st = 0; st < VKA_NSTAGE; st++) {
        const vka_shader *s = ps.sh[st];
        uint32_t use = s ? pn_rg_shader_use((const uint8_t *)s->b, offsetof(dmsh_vk_bind, kind), offsetof(dmsh_vk_bind, flags), sizeof *s->b, s->e->bind_count) : 0;
        if (s && ((st == 2 && s->gs_fx > 0) || (use & PN_RG_USE_WRITES))) out->writing_stages |= 1u << st;
        if (st != 1 && (pn_rg_use_loud(use, g_rules) || (out->writing_stages >> st & 1))) out->pre_frag_quiet = false;
        if (use & (PN_RG_USE_READS | PN_RG_USE_WRITES)) no_img_read = false;
    }
    if (fs && (!out->facts_known || (out->unbounded_reads & 2))) no_img_read = false;
    out->img_read_free = no_img_read;
    out->tf_capture = ps.sh[0] && !ps.sh[2] && !ps.sh[3] && !ps.sh[4] && vka_tf_noted(ps.sh[0]);
    return m;
}

// ---------- The replay's side ----------
int vka_rg_begin(uint64_t queue, uint64_t sub, const uint64_t *h, uint32_t n, void *twins) {
    uint32_t rules = RG_RULES(); int cmp = RG_LIVE_ON(), on = cmp || rules, was = g_rg_was_on, ran = g_ran;   // (a rule applied plans as the comparison does)
    g_rg_was_on = on; g_ran = 1;
    if (!on || g_rg_refused) return 0;
    if (g_rg && (!was || rules != g_rules || cmp != g_cmp)) { pn_rg_destroy(g_rg); g_rg = NULL; }   // on again: what it knew of the queues before the gap is stale; other rules, or the comparison switched: made again
    if (!g_rg) {
        PnRgConfig c = {.abi_version = (uint32_t)PN_RG_ABI_MAJOR << 16 | PN_RG_ABI_MINOR, .rule_mask = rules | (ran ? PN_RG_RULE_QUEUES_UNSEEN : 0u) | (cmp ? 0u : (PN_RG_RULE_NO_COMPARE | PN_RG_RULE_MARKS_ONLY)), .policy = {.split_inside_pass = !vka_hal_no_midpass_split() && vka_hal_defaults()->chunk_pass_default}};   // B3 and L7 read the marks. L2 and shadow comparison still need the passes.
        g_rules = rules; g_cmp = cmp;
        if (!(g_rg = pn_rg_create(&c))) { g_rg_refused = 1; VRED("render graph comparison: the render graph refused this build's header (ABI %u.%u): off", PN_RG_ABI_MAJOR, PN_RG_ABI_MINOR); return 0; }
    }
    PnRgShadowSwitches sw;
    if (!vka_rg_switches(&sw)) return 0;   // (no command buffer: the replay opens no pass in this submission)
    PnRgShadowHooks k = {.ctx = twins, .segment = seg_cb, .targets = targets_cb, .bind = bind_cb, .program = prog_cb};
    pn_rg_shadow_submit(g_rg, queue, sub, h, n, &k, &sw);   // (one it could not plan is counted failed there; its ends and done are absorbed)
    return 1;
}
void vka_rg_enter(uint64_t sub, uint32_t *count) { g_sub = sub; vka_rg_n = count; }
void vka_rg_commit(int parked) { if (vka_rg_n && !parked) vka_rg_at = *vka_rg_n; }   // before the commit's pass end: the final one is after the last record
void vka_rg_leave(int parked) {
    if (!vka_rg_n) return;
    vka_rg_n = NULL;
    if (parked) return;
    pn_rg_shadow_done(g_rg, g_sub);
    if (++g_ndone == 500 || !(g_ndone % 2000)) vka_rg_log_summary();
}
void vka_rg_log_summary(void) { char b[1024]; if (g_rg && RG_LIVE_ON() && pn_rg_shadow_summary(g_rg, b, sizeof b)) VLOG("render graph comparison: %s", b); }   // also at a replay's end (vka_replay.c)
void vka_rg_end(uint32_t bits) { if (vka_rg_n && g_cmp) pn_rg_shadow_end(g_rg, g_sub, vka_rg_at, bits); }
void vka_rg_cond(uint32_t outcome) { if (vka_rg_n) pn_rg_shadow_cond(g_rg, g_sub, outcome); }
int vka_rg_quiet(void) { return vka_rg_n && (g_rules & PN_RG_RULE_B3_END_NARROW) && pn_rg_plan_quiet(g_rg, g_sub, vka_rg_at); }   // PEANUTS: rule B3, a pass begun at the record replayed may overlap the passes before it (vka_gbar.c); not seen: vertex, index or indirect reads of memory a render target also holds
// L2: the queued clears to fold into the pass beginning at the record being replayed (bit k: c[k]), -1: the replay decides (pn_rg_plan_fold)
int vka_rg_fold(const vka_pclear *c, int n, uint32_t w, uint32_t h) {
    PnRgQueuedClear q[16];
    if (!vka_rg_n || !g_rules || n > 16) return -1;
    for (int k = 0; k < n; k++) q[k] = (PnRgQueuedClear){(uint64_t)(uintptr_t)c[k].im, c[k].rc.offset.x, c[k].rc.offset.y, c[k].rc.extent.width, c[k].rc.extent.height};
    return pn_rg_plan_fold(g_rg, g_sub, vka_rg_at, q, (uint32_t)n, w, h);
}
void vka_rg_pass_ops(VkRenderingAttachmentInfo *ca, int n, VkRenderingAttachmentInfo *d,
    VkRenderingAttachmentInfo *s, uint32_t kept, uint32_t w, uint32_t h, uint32_t smp, uint32_t elig, int *l6) {
    if (l6) *l6 = 0;
    if (!vka_rg_n) return;
    bool rdy = (g_rules & PN_RG_RULE_L6_OVERWRITE) && elig && vka_oq_l6(3, 0);
    PnRgPassOps o = {0};
    pn_rg_pass_ops(g_rg, g_sub, vka_rg_at, (d ? PN_RG_DS_DEPTH : 0u) | (s ? PN_RG_DS_STENCIL : 0u), kept, w, h, smp, rdy ? elig : 0u, rdy && vka_oq_l6(2, 0), &o);
    if (d && (o.ds_none & PN_RG_DS_DEPTH)) d->storeOp = VK_ATTACHMENT_STORE_OP_NONE;
    if (s && (o.ds_none & PN_RG_DS_STENCIL)) s->storeOp = VK_ATTACHMENT_STORE_OP_NONE;
    for (int i = 0; i < n && i < 8 && ca; i++) {
        if (ca[i].imageView && ca[i].storeOp == VK_ATTACHMENT_STORE_OP_STORE && (o.l8_col_dc & (1u << i)))
            ca[i].storeOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
        if (ca[i].imageView && ca[i].loadOp == VK_ATTACHMENT_LOAD_OP_LOAD && (o.l6_dc & (1u << i)))
            ca[i].loadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
    }
    if (d && d->imageView && d->storeOp == VK_ATTACHMENT_STORE_OP_STORE && (o.l8_ds_dc & PN_RG_DS_DEPTH)) d->storeOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    if (s && s->imageView && s->storeOp == VK_ATTACHMENT_STORE_OP_STORE && (o.l8_ds_dc & PN_RG_DS_STENCIL)) s->storeOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    if (l6) *l6 = o.l6_action;
}
void vka_rg_flush_wait(VkCommandBuffer cb) { PnRgBarrier b; if (vka_rg_n && g_rg && cb && !pn_rg_cb_switch(g_rg, PN_RG_CB_FLUSH_WAIT, &b) && b.emit) vka_barrier_stages(cb, b.src_stage, b.src_access, b.dst_stage, b.dst_access); }   // (the tracker is not fed in the comparison: no barrier until passes are planned)
#else
int vka_rg_begin(uint64_t queue, uint64_t sub, const uint64_t *h, uint32_t n, void *twins __attribute__((unused))) { (void)queue; (void)sub; (void)h; (void)n; return 0; }
void vka_rg_enter(uint64_t sub, uint32_t *count) { (void)sub; (void)count; }
void vka_rg_commit(int parked) { (void)parked; }
void vka_rg_leave(int parked) { (void)parked; }
void vka_rg_log_summary(void) {}
void vka_rg_end(uint32_t bits) { (void)bits; }
void vka_rg_cond(uint32_t outcome) { (void)outcome; }
int vka_rg_quiet(void) { return 0; }
int vka_rg_fold(const vka_pclear *c, int n, uint32_t w, uint32_t h) { (void)c; (void)n; (void)w; (void)h; return -1; }
void vka_rg_flush_wait(VkCommandBuffer cb) { (void)cb; }
void vka_rg_pass_ops(VkRenderingAttachmentInfo *ca __attribute__((unused)), int n __attribute__((unused)), VkRenderingAttachmentInfo *d __attribute__((unused)), VkRenderingAttachmentInfo *s __attribute__((unused)), uint32_t kept __attribute__((unused)), uint32_t w __attribute__((unused)), uint32_t h __attribute__((unused)), uint32_t smp __attribute__((unused)), uint32_t elig __attribute__((unused)), int *l6) { if (l6) *l6 = 0; }
#endif
#endif
