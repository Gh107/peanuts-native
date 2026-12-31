// SPDX-License-Identifier: GPL-3.0-only
// The render graph's side of the replay (src/diag/host/rg_facts.rs) between a made-up replay and a made-up render graph (the linker's --wrap): prints what
// each is asked and what it answers. tests/test_rg_facts_old_c.py compares their sums with rg_facts_sums.txt, which has what the C (archive/c-reference) made.
// Usage: compare_rg_facts <n>: submissions, records, programs, targets and passes of random order n. 0: so many submissions that the summary line comes.
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <vulkan/vulkan_core.h>
#include "pn_engine_config.h"
#include "pn_gpu_hal.h"
#include "pn_nvn_objects.h"
#include "pn_pso.h"
#include "pn_rendergraph.h"
#include "pn_vk_backend.h"
#include "../../../../engine/gfx/nvn/dmsh_abi_vk.h"
// The targets' record (engine/gfx/nvn/ir/nvn_ir_gen.h)
typedef struct { int32_t n; const PnNvnTexture *color[8]; PnNvnTextureView cview[8]; uint8_t has_cview[8]; const PnNvnTexture *depth; PnNvnTextureView dview; uint8_t has_dview; } p_set_rt;
typedef PnVkbReplayShader shader;
extern uint32_t *vka_rg_n, vka_rg_at;
int vka_rg_begin(uint64_t queue, uint64_t sub, const uint64_t *h, uint32_t n, void *twins);
void vka_rg_enter(uint64_t sub, uint32_t *count);
void vka_rg_commit(int parked);
void vka_rg_leave(int parked);
void vka_rg_end(uint32_t bits);
void vka_rg_cond(uint32_t outcome);
void vka_rg_flush_wait(VkCommandBuffer cb);
int vka_rg_quiet(void);
int vka_rg_fold(const PnVkbClear *c, int n, uint32_t w, uint32_t h);
void vka_rg_pass_ops(VkRenderingAttachmentInfo *ca, int n, VkRenderingAttachmentInfo *d, VkRenderingAttachmentInfo *s, uint32_t kept, uint32_t w, uint32_t h,
    uint32_t smp, uint32_t elig, int *l6);
void nvn_tf_ctl_note(const uint8_t key[8], const void *control);

#define SAY(...) printf(__VA_ARGS__)
#define U(v) ((unsigned long long)(v))
#define N(h) U((uintptr_t)(h))
static uint64_t seed;
static uint64_t below(uint64_t n) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return seed % n;
}
static int one_in(int n) { return below(n) == 0; }
// Numbers for a list or a call, whose own order is the compiler's
#define SOME uint64_t r[10]; for (int k_ = 0; k_ < 10; k_++) r[k_] = below(1u << 30)

// ---------- The replay ----------
static PnLiveControls live;
static int no_live, quirk, xfb;
static PnBackendDefaults defaults;
PnLiveControls *vka_rt_live(void) { return no_live ? NULL : &live; }
uint32_t vka_hal_quirks(void) { return quirk ? PN_QUIRK_NO_MIDPASS_SPLIT : ~PN_QUIRK_NO_MIDPASS_SPLIT; }
const PnBackendDefaults *vka_hal_defaults(void) { return &defaults; }
int vka_xfb(void) { return xfb; }
VkCommandBuffer vka_rp_cb(void) { return one_in(4) ? NULL : (VkCommandBuffer)3; }
int vka_rg_switches(PnRgShadowSwitches *s) {
    *s = (PnRgShadowSwitches){.chunk_draws = 1 + below(9)};
    return !one_in(5);
}
void vka_barrier_stages_at(VkCommandBuffer cb, uint32_t from, uint32_t written, uint32_t to, uint32_t read, const char *file, int line) {
    SAY("barrier %llx: %x %x to %x %x\n", N(cb), from, written, to, read);
}
size_t pn_nvn_twin_len(const void *twins, uint64_t at) {
    SAY("copy of %llx in %llx\n", U(at), N(twins));
    return twins ? at >> 4 & 0xff : 0;
}
uint64_t dm_guest_unmapped(uintptr_t at, size_t n) { return (at >> 12 & 3) == 3 ? n : 0; }
int vka_tex_rt_extent(const PnNvnTexture *t, const PnNvnTextureView *v, int has_v, uint32_t *w, uint32_t *h, uint32_t *nl) {
    int r = (int)below(5) - 1;
    SAY("extent of %llu, view %d %x: %d\n", U(t->serial), !!has_v, has_v ? v->base_level : 0, r);
    *w = *h = *nl = 0;
    if (r > 0) *w = 1 + below(99), *h = 1 + below(99), *nl = below(4);
    return r;
}
static shader shaders[24];
static dmsh_vk_entry entries[24];
static dmsh_vk_bind binds[64];
int vka_prog_shaders_peek(const PnNvnProgram *p, PnVkbProgramShaders *out) {
    memset(out, 0, sizeof *out);
    if (!p || !p->serial || one_in(6)) return 0;
    for (int i = 0; i < 8; i++)
        if (one_in(i < 2 ? 2 : 5)) out->shaders[i] = &shaders[below(24)];
    if (one_in(4)) out->bad = 1u << below(9);
    return 1;
}
static void log_line(const char *line) { SAY("%s\n", line); }
static int decoded(int format) { return format & 1; }
static void format_properties(VkPhysicalDevice p, VkFormat f, VkFormatProperties *o) { *o = (VkFormatProperties){0, f % 7 == 3 ? 0 : ~0u, ~0u}; }
static VkResult query_pool(VkDevice d, const VkQueryPoolCreateInfo *i, const VkAllocationCallbacks *a, VkQueryPool *o) { *o = (VkQueryPool)7; return VK_SUCCESS; }
static void nothing(void) {}
static int once(void) { return 1; }
static PnVkbFn proc_addr(void *device, const char *name) { return strcmp(name, "vkCreateQueryPool") ? (PnVkbFn)nothing : (PnVkbFn)query_pool; }
static const PnEngineConfig *config(void) {
    static PnEngineConfig c;
    c.exec.occlusion = true;
    return &c;
}

// ---------- The render graph ----------
static PnRgShadowSwitches last;
int32_t __wrap_pn_rg_replay_graph(PnRgReplayGraph *r, uint32_t version, uint32_t rules, bool compare, bool split) {
    int made = one_in(12) ? -1 : !one_in(8);
    SAY("graph %llx, rules %x, compares %d: version %x, rules %x, compare %d, split %d: %d\n", N(r->graph), r->rules, r->compares, version, rules, compare, split, made);
    r->graph = made > 0 ? (PnRenderGraph *)(uintptr_t)(0x100 + below(9)) : NULL;
    r->rules = rules, r->compares = compare;
    return made;
}
static void attachment(const char *what, const PnRgAttachment *a) {
    SAY(" %s %d: %llu %llu, %ux%u, %u, %x\n", what, a->present, U(a->serial), U(a->view), a->width, a->height, a->layers, a->channels);
}
static PnNvnTexture textures[24];
static PnNvnProgram programs[8];
static PnNvnTextureView view(void) {
    SOME;
    PnNvnTextureView v = {.set = r[0], .target = r[1] % 10, .base_level = r[2] % 5, .levels = r[3] % 4, .min_layer = r[4] % 6, .layers = r[5] % 4};
    v.format = one_in(3) ? 0x25 : 1 + below(0x60);
    return v;
}
static void targets(const PnRgShadowHooks *k) {
    p_set_rt rt = {.n = (int)below(12) - 1};
    rt.has_dview = one_in(2);
    rt.dview = view();
    for (int i = 0; i < 8; i++) {
        rt.color[i] = one_in(6) ? NULL : &textures[below(24)];
        rt.cview[i] = view();
        rt.has_cview[i] = one_in(2);
    }
    if (!one_in(6)) rt.depth = &textures[8 + below(16)];
    PnRgTargets o = {0};
    k->targets(k->ctx, &rt, &o);
    SAY("targets %d: %u, depth %d, stencil %d, %u %u %u\n", rt.n, o.n_colors, o.depth_aspect, o.stencil_aspect, o.width, o.height, o.layers);
    for (int i = 0; i < 8; i++) attachment("colour", &o.colors[i]);
    attachment("depth", &o.depth);
}
static void program(const PnRgShadowHooks *k) {
    uint64_t prog = one_in(9) ? 0 : (uintptr_t)&programs[below(8)], other = (uintptr_t)&shaders[below(24)], stamp = 9;
    uint64_t serial = k->program(k->ctx, prog, &stamp);
    uint32_t stages = below(64);
    PnRgProgramFacts o = {0};
    uint32_t m = k->bind(k->ctx, prog, stages, &o);
    SAY("program %llu (%llu): %x of %x, key %llu, writes %x, %d%d%d%d%d, shader %d\n", U(serial), U(stamp), m, stages, U(o.key), o.writing_stages, o.tf_capture, o.bound, o.known,
        o.pre_frag_quiet, o.img_read_free, o.vertex ? (int)((shader *)(uintptr_t)o.vertex - shaders) : -1);
    SAY(" pixel %d: %x %x, %d%d%d %x\n", o.facts_known, o.fs_outputs, o.fs_full_outputs, o.fs_discard, o.fs_sample_mask, o.fs_depth_write, o.unbounded_reads);
    SAY(" captures %d %d\n", k->captures(k->ctx, o.vertex), k->captures(k->ctx, other));
}
int32_t __wrap_pn_rg_shadow_submit(PnRenderGraph *g, uint64_t queue, uint64_t sub, const uint64_t *h, uint32_t n, const PnRgShadowHooks *k, const PnRgShadowSwitches *s) {
    last = *s;
    SAY("submit to %llx: queue %llu, submission %llu, %u from %llx, parts of %u\n", N(g), U(queue), U(sub), n, U(h[0]), s->chunk_draws);
    for (int i = below(12); i > 0; i--) {
        size_t len = 1;
        uint64_t at = below(1 << 20) << 3;
        if (one_in(5)) at = below(5000);
        if (one_in(6)) at += 2;
        switch (below(3)) {
        case 0: {
            const uint8_t *p = k->segment(k->ctx, at, &len);
            SAY("segment %llx: %llx, %zu\n", U(at), N(p), len);
            break;
        }
        case 1: targets(k); break;
        default: program(k);
        }
    }
    return 0;
}
void __wrap_pn_rg_shadow_done(PnRenderGraph *g, uint64_t sub) { SAY("done %llx %llu\n", N(g), U(sub)); }
void __wrap_pn_rg_shadow_end(PnRenderGraph *g, uint64_t sub, uint32_t at, uint32_t bits) { SAY("end %llx %llu %u: %x\n", N(g), U(sub), at, bits); }
void __wrap_pn_rg_shadow_cond(PnRenderGraph *g, uint64_t sub, uint32_t how) { SAY("condition %llx %llu: %x\n", N(g), U(sub), how); }
size_t __wrap_pn_rg_shadow_summary(PnRenderGraph *g, char *b, size_t n) {
    SAY("summary of %llx in %zu\n", N(g), n);
    return one_in(3) ? 0 : (size_t)snprintf(b, n, "so far %llu", U(below(1000)));
}
bool __wrap_pn_rg_plan_quiet(PnRenderGraph *g, uint64_t sub, uint32_t at) {
    SAY("quiet? %llx %llu %u\n", N(g), U(sub), at);
    return one_in(2);
}
int32_t __wrap_pn_rg_plan_fold(PnRenderGraph *g, uint64_t sub, uint32_t at, const PnRgQueuedClear *c, uint32_t n, uint32_t w, uint32_t h) {
    SAY("fold %llx %llu %u: %u into %ux%u\n", N(g), U(sub), at, n, w, h);
    for (uint32_t i = 0; i < n; i++) SAY(" %llx: %d %d %u %u\n", U(c[i].image), c[i].x, c[i].y, c[i].w, c[i].h);
    return (int32_t)below(1 << 16) - 1;
}
bool __wrap_pn_rg_pass_ops(PnRenderGraph *g, uint64_t sub, uint32_t at, uint32_t present, uint32_t kept, uint32_t w, uint32_t h, uint32_t samples, uint32_t elig, bool measure,
    PnRgPassOps *o) {
    SAY("pass %llx %llu %u: %x, kept %x, %ux%u, %u, %x, %d\n", N(g), U(sub), at, present, kept, w, h, samples, elig, measure);
    SOME;
    *o = (PnRgPassOps){.ds_none = r[0] % 8, .l8_col_dc = r[1] % 256, .l8_ds_dc = r[2] % 8, .l6_dc = r[3] % 256, .l6_action = r[4] % 3};
    return one_in(2);
}
int32_t __wrap_pn_rg_cb_switch(PnRenderGraph *g, uint32_t mode, PnRgBarrier *o) {
    SAY("switch %llx: %u\n", N(g), mode);
    SOME;
    *o = (PnRgBarrier){.src_stage = r[0], .src_access = r[1], .dst_stage = r[2], .dst_access = r[3], .emit = r[4] % 2};
    return one_in(4) ? -1 : 0;
}
bool __wrap_pn_pso_facts_get(uint64_t key, PnPsoFsFacts *o) {
    if (one_in(4)) return false;
    SAY("facts of %llu\n", U(key));
    SOME;
    *o = (PnPsoFsFacts){r[0] % 2, r[1] % 2, r[2] % 2, r[3] % 3 ? 0 : r[4] % 4};
    return true;
}

// ---------- The objects ----------
static void set_up(void) {
    PnVkbTexHost host;
    PnVkbTexDevice device = {.device = (void *)1, .physical = (void *)2, .live = &live};
    PnVkbExecHost exec_host;
    PnVkbExecDevice exec = {.device = (void *)1, .host_query_reset = true, .precise = true, .proc_addr = (PnVkbFn)proc_addr};
    for (void (**f)(void) = (void *)&host; f < (void (**)(void))(&host + 1); f++) *f = nothing;
    for (void (**f)(void) = (void *)&exec_host; f < (void (**)(void))(&exec_host + 1); f++) *f = nothing;
    for (PnVkbFn *f = (void *)&device.fns; f < (PnVkbFn *)(&device.fns + 1); f++) *f = (PnVkbFn)nothing;
    host.log = host.red = exec_host.log = exec_host.red = log_line;
    host.red_repeat = exec_host.red_repeat = once;
    host.bcn_fallback = decoded;
    exec_host.cfg = config, exec_host.live = vka_rt_live;
    device.fns.format_properties = (PnVkbFn)format_properties;
    exec.fns.begin_query = exec.fns.end_query = (PnVkbFn)nothing;
    if (!pn_vkb_tex_init(&host, &device)) abort();
    pn_vkb_exec_host(&exec_host);
    if (!one_in(4)) pn_vkb_exec_device(&exec);
    for (int i = 0; i < 64; i++) {
        SOME;
        binds[i] = (dmsh_vk_bind){.kind = r[0] % 2 ? 1 : r[1] % 24, .flags = r[2] % 3 ? 0 : r[3]};
    }
    for (int i = 0; i < 24; i++) {
        SOME;
        uint8_t key[8] = {[7] = i + 1};
        static uint8_t control[0x760];
        control[0x6dc] = 12, control[0x6e8] = 1, control[0xdc] = 0x20, control[0x4dc] = 3;   // a buffer of one position
        entries[i] = (dmsh_vk_entry){.key = i + 1, .bind_count = r[0] % 4, .fout_mask = r[1]};
        shaders[i].drawn.shader = (PnVkbShader){.key = i + 1, .entry = (void *)&entries[i], .binds = &binds[r[2] % 60]};
        for (int k = 0; k < 8; k++) shaders[i].drawn.shader.fcomp[k] = one_in(2) ? 15 : below(16);
        shaders[i].drawn.claims = (int)below(3) - 1;
        if (one_in(2)) nvn_tf_ctl_note(key, control);
        PnNvnTexture *t = &textures[i];
        t->serial = one_in(9) ? 0 : 100 + i;
        t->d = (PnNvnTexDesc){.target = r[3] % 3 ? r[4] % 10 : 2, .format = r[5] % 2 ? 0x25 : r[6] % 0x90, .width = r[7] % 300, .height = r[8] % 300, .depth = r[9] % 9};
        t->d.levels = below(6);
        if (i > 15) t->d.format = 0x31 + i % 6;   // the depth and stencil formats
        t->L.layers = below(7);
    }
    for (int i = 0; i < 8; i++) programs[i].serial = one_in(8) ? 0 : 50 + i;
}
static VkRenderingAttachmentInfo target(void) {
    SOME;
    return (VkRenderingAttachmentInfo){.sType = VK_STRUCTURE_TYPE_RENDERING_ATTACHMENT_INFO, .imageView = r[0] % 5 ? (VkImageView)9 : VK_NULL_HANDLE, .loadOp = r[1] % 3,
        .storeOp = r[2] % 4 == 0 ? VK_ATTACHMENT_STORE_OP_DONT_CARE : VK_ATTACHMENT_STORE_OP_STORE, .clearValue.color.uint32 = {1, 2, 3, 4}};
}
static void said(const VkRenderingAttachmentInfo *a) { SAY(" %llx %d %d\n", N(a->imageView), a->loadOp, a->storeOp); }
static void pass(void) {
    VkRenderingAttachmentInfo ca[10], d = target();
    VkRenderingAttachmentInfo s = target();
    int n = below(11), l6 = 77;
    for (int i = 0; i < 10; i++) ca[i] = target();
    SOME;
    vka_rg_pass_ops(r[0] % 9 ? ca : NULL, n, r[1] % 2 ? &d : NULL, r[2] % 2 ? &s : NULL, r[3] % 9, r[4] % 99, r[5] % 99, 1 + r[6] % 2, r[7] % 3 ? r[8] % 256 : 0, r[9] % 9 ? &l6 : NULL);
    SAY("ops of %d: %d\n", n, l6);
    for (int i = 0; i < 10; i++) said(&ca[i]);
    said(&d), said(&s);
}
static void fold(void) {
    static PnVkbClear c[20];
    int n = one_in(5) ? 15 + below(4) : below(5);
    for (int i = 0; i < n; i++) {
        SOME;
        c[i] = (PnVkbClear){.image = (void *)(uintptr_t)(16 * r[0]), .rect = {(int)(r[1] % 9) - 4, (int)(r[2] % 9) - 4, r[3], r[4]}};
    }
    SAY("folds of %d: %d\n", n, vka_rg_fold(c, n, 100 + n, 200 + n));
}
static void records(void) {
    for (int i = below(14); i > 0; i--) {
        if (vka_rg_n) vka_rg_at = (*vka_rg_n)++;
        switch (below(7)) {
        case 0: vka_rg_end(below(1 << 12)); break;
        case 1: vka_rg_cond(below(8)); break;
        case 2: SAY("quiet: %d\n", vka_rg_quiet()); break;
        case 3: fold(); break;
        case 4: vka_rg_flush_wait(one_in(4) ? NULL : (VkCommandBuffer)4); break;
        default: pass();
        }
    }
}
int main(int argc, char **argv) {
    int run = argc > 1 ? atoi(argv[1]) : 1;
    dup2(1, 2);   // the log among the calls
    setvbuf(stdout, NULL, _IONBF, 0);
    seed = 0x9e3779b97f4a7c15ull * (run + 2);
    set_up();
    if (one_in(5)) pn_vkb_oq_on();
    records();   // (no submission is compared yet)
    static uint32_t counts[4];
    for (int i = 0; i < (run ? 150 : 4400); i++) {
        no_live = one_in(12), quirk = one_in(3), xfb = one_in(2), defaults.chunk_pass_default = below(2) * 7;
        atomic_store(&live.rg_shadow, run ? one_in(2) : i % 3 != 0);
        atomic_store(&live.rg_rules, one_in(3) ? -1 : (int32_t)(below(1 << 30)));
        uint64_t handles[2] = {0x1000 + i, 0x2000}, sub = 1000 + i;
        uint32_t *count = &counts[i % 4];
        if (!vka_rg_begin(i % 3, sub, handles, 1 + i % 2, one_in(3) ? NULL : (void *)0x5000)) {
            SAY("no graph\n");
            if (run) records();
            continue;
        }
        *count = 0;
        for (int parked = run && one_in(3); parked >= 0; parked--) {   // (a parked one goes on after another run)
            vka_rg_enter(sub, count);
            if (run) records();
            vka_rg_commit(parked);
            SAY("commit %d: %u of %u\n", parked, vka_rg_at, *count);
            vka_rg_end(below(1 << 12));
            vka_rg_leave(parked);
            SAY("left: %d\n", vka_rg_n != NULL);
        }
        vka_rg_leave(0);   // (it is not one now)
    }
}
