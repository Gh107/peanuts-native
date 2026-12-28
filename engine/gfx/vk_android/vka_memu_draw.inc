// SPDX-FileCopyrightText: Copyright 2026 Hokkaido contributors (the compute mesh emulation: pavelgajdo/Hokkaido #569)
// SPDX-FileCopyrightText: Copyright 2026 Banana Native (this port)
// SPDX-License-Identifier: GPL-3.0-or-later
// Included by vka_draw.c (its bindings and descriptor writes): the compute work of NVN2 task and mesh draws drawn through compute (peanuts-docs/reference/rendering.md "Mesh draws through compute"; vka_memu.c, vka_memu_spv.c). vka_exec.c's look-ahead (memu_scan) finds, when a render pass is about to open, every mesh draw from there to the next record that could change what they read or the pass's targets (a dispatch, copy, fill, inline update, barrier, render target change, wait, render condition), and walks those records three times with the replay state as it will be at each draw (vka_state_op on a copy): 1 (MEMU_ADD) each draw's shaders, compute pipelines and record (its count and first workgroup: the direct draw's, or its indirect record copied on the GPU); then the setup pass: payload and count space for task draws, the mesh output and the dispatch / draw arguments of draws without a task; 2 (MEMU_TASK) each task draw's task workgroups (vkCmdDispatchIndirect); then the distribution pass: each task draw's offsets and mesh output; 3 (MEMU_MESH) each draw's mesh workgroups; with one barrier between the steps (memu_bar), so the pass's whole mesh work costs five barriers (three without a task draw) and no render pass break; Hokkaido ended the pass for each draw. The draws then find their record (vka_memu_cur) and draw the arena with the mesh shader's vertex shader: vkCmdDrawIndexedIndirect (indexed triangles) or vkCmdDrawIndirect. A mesh draw met inside an open pass that the look-ahead did not reach ends the pass and has the look-ahead run from it (counted: "render passes split"). GPL-3.0-or-later. A draw's entry is the next one of its record in walk order, not the first one of its record (vka_memu_order.h: one look-ahead can meet a record more than once) The look-ahead also crosses game barriers (DM_VK_MESH_EMU_BAR, vka_exec.c memu_walk): each entry keeps how many it crossed before its draw (bar); the replay counts the barriers it meets (vka_memu_bar_met) and drops the entries past one it did not take inside the pass, which a new look-ahead from there then makes again
#include "vka_memu_order.h"
enum { MEMU_MAX = VKA_MEMU_ORDER_MAX };
typedef struct { int ok, rec, indexed, points, task, mesh; vka_shader *vs, *ts, *ms, *tcs, *mcs; vka_layout tl, ml; VkPipeline tp, mp; } memu_ent;
static struct { int live, ntask, bars, rw, xfer, setup, dist; vka_memu_order o; memu_ent e[MEMU_MAX]; uint16_t bar[MEMU_MAX]; vka_span rec; VkBuffer arena, ctl; uint32_t cap; } MB;
static memu_ent *g_memu_cur;
static struct { VkDevice dev; const vka_shader *cs; uint64_t key; vka_layout lay; VkPipeline p; } g_mpc[64];
static int memu_pipe(vka_shader *cs, vka_layout *lay, VkPipeline *p) {
    typeof(g_mpc[0]) *c = &g_mpc[(cs->key ^ (cs->key >> 6)) & 63];
    if (c->dev == V.dev && c->cs == cs && c->key == cs->key && c->p) { *lay = c->lay; *p = c->p; return 1; }
    vka_shader *c5[VKA_NSTAGE] = {0}; c5[5] = cs; if (!vka_layout_of(c5, 1, lay) || !(*p = vka_cs_pipeline(cs, lay))) return 0;
    *c = (typeof(g_mpc[0])){V.dev, cs, cs->key, *lay, *p}; return 1; }
uint64_t vka_memu_n_cross, vka_memu_n_dropped, vka_memu_n_nbar;   // entries made past a game barrier, entries dropped at a barrier not taken in the pass, the batches' own barriers
static int memu_bflags(const vka_shader *s) {   // bit 0: not hoistable past a game barrier; bit 1: writes memory (memu_bar(1) keeps ALL_COMMANDS)
    if (!s || !s->e || !s->b) return (s && s->e && s->e->bind_count) ? 3 : 0;
    int f = 0;
    for (unsigned i = 0; i < s->e->bind_count; i++)
        f |= (int)pn_vkb_mesh_bind_flags(s->b[i].kind, s->b[i].flags);
    return f;
}
void vka_memu_bar_met(int kept) {   // A game barrier the replay met (vka_exec.c); kept: taken inside the open pass (vka_rp_game_barrier). One not taken there ended the pass with a full barrier, or came
    if (kept) { if (MB.bars < 65535) MB.bars++; return; }
    vka_memu_n_dropped += (uint64_t)vka_memu_order_cut(&MB.o, MB.bar, MB.bars);
}
void vka_memu_cur(const uint8_t *p) { int i = vka_memu_order_take(&MB.o, p); g_memu_cur = i < 0 ? NULL : &MB.e[i]; }
int vka_memu_on(void) { return V.memu; }
int vka_memu_has(const uint8_t *p) { return vka_memu_order_find(&MB.o, p) >= 0; }   // the batch still has an entry for a meeting of record p
static memu_ent *memu_find(void) { return g_memu_cur; }   // the entry of the draw being replayed (vka_memu_cur), NULL none
static void memu_write(uint32_t binding, VkBuffer b, VkDeviceSize off, VkDeviceSize range) {
    if (g_w.n == 512) return;
    uint32_t k = g_w.n++;
    g_w.bi[k] = (VkDescriptorBufferInfo){b, off, range};
    g_w.w[k] = (VkWriteDescriptorSet){VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstBinding = binding, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &g_w.bi[k]};
}
static void memu_bind_arena(void) { memu_write(VKA_MEMU_ARENA_BINDING, MB.arena, 0, VK_WHOLE_SIZE); }
static int memu_dispatch(const vka_dstate *d, int st, vka_shader *cs, const vka_layout *lay, VkPipeline p, int idx, uint32_t argw) {
    vka_res *r = g_wk.r[5]; int pool = 0; char why[200];
    int n = vka_walk(&d->b, st, cs->e, cs->b, cs->lib->h->ssbo_align, V.sb_align, rd_cb, NULL, r, 512, &pool, why, sizeof why);
    if (n < 0) { static _Atomic int k; if (atomic_fetch_add(&k, 1) < 8) VRED("%s shader through compute %016llx: %s; skipped", st == 6 ? "task" : "mesh", (unsigned long long)cs->key, why); return 0; }
    for (int i = 0; i < n; i++) if ((r[i].what == VKA_R_TEX || r[i].what == VKA_R_IMG) && r[i].tid && (vka_tex_id_pending_rec(r[i].tid, r[i].dim) || (r[i].what == VKA_R_IMG && vka_tex_id_storage_pending(r[i].tid)))) {
        MB.xfer = 1;
        vka_tex_id_view(r[i].tid, g_cb, r[i].dim, pn_tex_wbf_view_of_binding(r[i].what == VKA_R_IMG, r[i].flags, DMSH_VK_BF_RW), NULL);   // (images first used: made now, outside the pass)
    }
    g_w.n = 0;
    if (!stage_writes(d, st, cs, r, n, pool, NULL)) return 0;
    memu_write(VKA_MEMU_ARENA_BINDING, MB.arena, 0, VK_WHOLE_SIZE);
    memu_write(VKA_MEMU_REC_BINDING, MB.rec.buf, MB.rec.off, (VkDeviceSize)MEMU_MAX * VKA_MEMU_REC_WORDS * 4);
    if (!sets_push(lay, VK_PIPELINE_BIND_POINT_COMPUTE, pool)) return 0;
    uint32_t pc[4] = {(uint32_t)idx, 0, 0, 0};
    vk.vkCmdPushConstants(g_cb, lay->layout, VK_SHADER_STAGE_COMPUTE_BIT, 0, VKA_MEMU_PUSH_BYTES, pc);
    vk.vkCmdBindPipeline(g_cb, VK_PIPELINE_BIND_POINT_COMPUTE, p);
    if (vka_gp_active) vka_gp_note('c', cs->key, 0, 0);
    vk.vkCmdDispatchIndirect(g_cb, MB.rec.buf, MB.rec.off + ((VkDeviceSize)idx * VKA_MEMU_REC_WORDS + argw) * 4);
    return 1;
}
static int memu_helper(int dist) {   // A helper pass over the batch's records (setup: one invocation each; distribution: one workgroup each)
    VkPipeline ps, pd; VkPipelineLayout pl; VkDescriptorSetLayout sl;
    if (!vka_memu_helpers(&ps, &pd, &pl, &sl)) return 0;
    VkDescriptorSet set = VK_NULL_HANDLE;
    if (!V.push_desc && !(set = vka_aux_desc_alloc(sl))) return 0;
    VkDescriptorBufferInfo bi[3] = {{MB.rec.buf, MB.rec.off, (VkDeviceSize)MEMU_MAX * VKA_MEMU_REC_WORDS * 4}, {MB.ctl, 0, 64}, {MB.arena, 0, VK_WHOLE_SIZE}};
    VkWriteDescriptorSet w[3];
    for (uint32_t i = 0; i < 3; i++) w[i] = (VkWriteDescriptorSet){VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set, .dstBinding = i, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &bi[i]};
    vk.vkCmdBindPipeline(g_cb, VK_PIPELINE_BIND_POINT_COMPUTE, dist ? pd : ps);
    if (V.push_desc) vk.vkCmdPushDescriptorSetKHR(g_cb, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 3, w);
    else {
        vk.vkUpdateDescriptorSets(V.dev, 3, w, 0, NULL);
        vk.vkCmdBindDescriptorSets(g_cb, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, NULL);
    }
    pn_vkb_bind_reuse_invalidate_push(1);   // (another layout's push: the replay's last compute push is forgotten)
    for (int first = 0; first < MB.o.n;) {
        if (dist && MB.e[first].ok && MB.e[first].ts && !MB.e[first].task) { first++; continue; }
        int end = first + 1;
        while (dist && end < MB.o.n && !(MB.e[end].ok && MB.e[end].ts && !MB.e[end].task)) end++;
        uint32_t n = dist ? (uint32_t)(end - first) : (uint32_t)MB.o.n;
        uint32_t pc[4] = {(uint32_t)first, n, MB.cap, 0};
        vk.vkCmdPushConstants(g_cb, pl, VK_SHADER_STAGE_COMPUTE_BIT, 0, 16, pc);
        vk.vkCmdDispatch(g_cb, dist ? n : (n + 63) / 64, 1, 1);
        first = dist ? end : MB.o.n;
    }
    return 1;
}
static void memu_bar(int mode) {   // The barriers between a batch's steps order only its own compute work (the setup, task, distribution and mesh dispatches write the records and the arena; the next step reads them, as shader reads and as dispatch arguments), so they are compute to compute and indirect; the last one hands the mesh output to the draws (index and vertex reads, the draw arguments) and the mesh shaders' own storage writes to whatever comes after: from compute (and the transfers of images first used in the batch) to everything. The setup barrier is scoped to transfer and compute writes into compute when DM_VK_BAR_SCOPED is on (full otherwise). A batch without a task draw has no distribution step (its setup places every mesh output), so its mesh dispatches follow the setup's barrier: two barriers and a dispatch fewer
    uint32_t ss, sa, ds, da;
    pn_vkb_mesh_barrier((uint32_t)mode, MB.rw != 0, MB.xfer != 0, vka_bar_scoped() != 0, &ss, &sa, &ds, &da);
    VkMemoryBarrier mb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = sa, .dstAccessMask = da};
    vk.vkCmdPipelineBarrier(g_cb, ss, ds, 0, 1, &mb, 0, NULL, 0, NULL);
    vka_memu_n_nbar++;
    if (vka_gp_active) vka_gp_mark(g_cb, __FILE_NAME__, __LINE__ + mode);   // (DM_VK_GPUPROF: a step ends here)
}
enum { MEMU_BEGIN, MEMU_ADD, MEMU_SETUP, MEMU_TASK, MEMU_DIST, MEMU_MESH, MEMU_END };
int vka_memu_batch(int phase, const vka_dstate *d, const p_draw *dw, const uint8_t *p, int idx, int bars, int rc) {   // MEMU_ADD returns 0 when look-ahead stops before this draw (not hoistable), else 1; MEMU_SETUP returns 1 if the batch has task draws, else 0.
    if (phase == MEMU_BEGIN) { vka_memu_order_reset(&MB.o); MB.live = MB.ntask = MB.bars = MB.rw = MB.xfer = MB.setup = MB.dist = 0; g_memu_cur = NULL; return 1; }
    if (phase == MEMU_ADD) {
        if (MB.o.n == MEMU_MAX || !g_cb) return 1;
        vka_shader *ts = NULL, *ms = NULL; unsigned bad = 0;
        const prog_t *mp = d->bst[7];   // (as draw_body: the fragment stage's program when it has a mesh shader)
        { vka_shader *m = NULL; unsigned b2 = 0; if (d->bst[1] && d->bst[1] != mp && resolve(d->bst[1], 7, &m, &b2) && (m || (b2 & 1u << 7))) mp = d->bst[1]; }
        int res = resolve(mp, 6, &ts, &bad) && resolve(mp, 7, &ms, &bad) && !bad && ms;
        int bf = res ? (memu_bflags(ts) | memu_bflags(ms)) : 1;
        if ((bars > 0 && (MB.rw || (bf & 1))) || (rc && (bf & 2))) return 0;
        if (!MB.live) {
            MB.live = -1;
            int sa = V.sb_align > 64 ? (int)V.sb_align : 64;
            if (!vka_scratch((VkDeviceSize)MEMU_MAX * VKA_MEMU_REC_WORDS * 4, (VkDeviceSize)sa, &MB.rec) || !vka_memu_arena(g_cb, &MB.arena, &MB.ctl, &MB.cap)) return 1;
            vka_disp_settle(g_cb);   // (the dispatches before write what the batch reads: indirect records, buffers)
            MB.live = 1;
        }
        if (MB.live < 0) return 1;
        int ei = vka_memu_order_add(&MB.o, p); if (ei < 0) return 1;
        memu_ent *E = &MB.e[ei]; memset(E, 0, sizeof *E); E->rec = ei;
        MB.bar[ei] = (uint16_t)(bars < 65535 ? bars : 65535); if (bars > 0) vka_memu_n_cross++;
        uint32_t *r = (uint32_t *)(MB.rec.ptr + (size_t)E->rec * VKA_MEMU_REC_WORDS * 4); memset(r, 0, VKA_MEMU_REC_WORDS * 4);
        if (!res) return 1;
        vka_memu_sh *mi = vka_memu_of(ms), *ti = ts ? vka_memu_of(ts) : NULL;
        if (!mi || (ts && !ti)) return 1;
        E->ts = ts; E->ms = ms; E->vs = vka_memu_vs_of(ms); E->mcs = vka_memu_cs_of(ms, !vka_depth_zero()); E->tcs = ts ? vka_memu_cs_of(ts, 0) : NULL;
        if (!E->vs || !E->mcs || (ts && !E->tcs)) return 1;
        if (!memu_pipe(E->mcs, &E->ml, &E->mp)) return 1;
        if (ts && !memu_pipe(E->tcs, &E->tl, &E->tp)) return 1;
        pn_pso_memu_record(&mi->L, r);
        r[VKA_MEMU_R_FLAGS] |= ts ? VKA_MEMU_F_TASK : 0; r[VKA_MEMU_R_WT] = ts ? ti->L.payload_words : 0;
        r[VKA_MEMU_R_MAXG] = V.cs_groups < 65535 ? V.cs_groups : 65535;
        if (dw->ind) {   // {count, first}, as the GPU holds it now
            VkBuffer b; VkDeviceSize o;
            if (!vka_gpu_addr(dw->ind, 8, &b, &o) || (o & 3)) { static _Atomic int k; if (atomic_fetch_add(&k, 1) < 4) VRED("indirect mesh draw record at %#llx not in placed guest RAM: skipped", (unsigned long long)dw->ind); return 1; }   // resolve virtual pool buffers
            VkBufferCopy c = {o, MB.rec.off + ((VkDeviceSize)E->rec * VKA_MEMU_REC_WORDS + VKA_MEMU_R_COUNT) * 4, pn_vkb_mesh_memu_copy_bytes(dw->instances)};
            vk.vkCmdCopyBuffer(g_cb, b, MB.rec.buf, 1, &c);
        } else { r[VKA_MEMU_R_COUNT] = dw->count > 0 ? (uint32_t)dw->count : 0; r[VKA_MEMU_R_FIRST] = dw->first > 0 ? (uint32_t)dw->first : 0; }
        E->indexed = mi->L.indexed; E->points = mi->L.points; E->ok = 1; MB.ntask += ts != NULL;
        MB.rw |= (bf >> 1) & 1;
        return 1;
    }
    if (MB.live <= 0 || !MB.o.n) return 1;
    switch (phase) {
    case MEMU_SETUP: memu_bar(2); MB.setup = memu_helper(0); memu_bar(0); return MB.setup && MB.ntask > 0;
    case MEMU_TASK: if (MB.setup && idx < MB.o.n && MB.e[idx].ok && MB.e[idx].tcs) MB.e[idx].task = memu_dispatch(d, 6, MB.e[idx].tcs, &MB.e[idx].tl, MB.e[idx].tp, idx, VKA_MEMU_R_TASK_X); break;
    case MEMU_DIST: if (MB.setup && MB.ntask) { memu_bar(0); MB.dist = memu_helper(1); memu_bar(0); } break;
    case MEMU_MESH:
        if (idx < MB.o.n && MB.e[idx].ok) {
            memu_ent *e = &MB.e[idx];
            int ok = MB.setup && (!e->ts || (e->task && MB.dist));
            uint32_t argw = DRAW_LIVE_BOOL(memu_arg_align, 1) ? VKA_MEMU_R_MESH_XA : VKA_MEMU_R_MESH_X;
            e->mesh = ok ? memu_dispatch(d, 7, e->mcs, &e->ml, e->mp, idx, argw) : 0;
            if (!e->mesh) e->ok = 0;
        }
        break;
    case MEMU_END: memu_bar(1); vka_memu_n_batches++; vka_memu_n_draws += (uint64_t)MB.o.n; break;
    }
    return 1;
}
