// SPDX-License-Identifier: GPL-3.0-only
// The draw call as vka_draw.c made it before it moved to crates/rt-vk-backend/src/drawcall.rs, word for word but for the lists that restart, which came with the move; included by compare_drawcall.c, which has the names it
// uses. pn_vkb_list_restart_on_cpu and pn_rg_restarted_triangles were Rust already and are written again here.
// The guest indices of an indexed draw (the CPU's view): for primitives Vulkan has no topology for and 8-bit indices on a device without them. NULL: not readable
static uint8_t *read_indices(uint64_t addr, int itype, uint32_t count) {
    size_t n = (itype == 0 ? 1 : itype == 1 ? 2 : 4) * (size_t)count;
    uint8_t *raw = malloc(n + 4);
    if (raw && cpu_read(addr, raw, n)) return raw;
    free(raw); return NULL;
}
// The index buffer the command buffer holds (crates/rt-vk-backend, index.rs), and the Vulkan call for a new one
static PnVkbIndex IB;
static void ib_set(uint32_t how) {
    if (how == PN_VKB_INDEX_BIND)
        vk.vkCmdBindIndexBuffer(g_cb, IB.buf, IB.at, (VkIndexType)IB.ty);
    else if (how == PN_VKB_INDEX_BIND_RANGE)
        vk.vkCmdBindIndexBuffer2KHR(g_cb, IB.buf, IB.at, IB.size, (VkIndexType)IB.ty);
}
static void ib_bind(VkBuffer b, VkDeviceSize o, VkDeviceSize size, VkIndexType t) {
    ib_set(pn_vkb_index_bind(&IB, b, o, size, t, g_draw_caps));
}
// The multi-draw's records and its count, each in one buffer range: the GPU reads the count and at most n records from them
static int mdi_ranges(uint64_t ind, uint64_t cnt, uint32_t n, uint32_t st, uint32_t rec, VkBuffer *b, VkDeviceSize *o, VkBuffer *cb, VkDeviceSize *co) {
    return vka_gpu_addr(ind, pn_rg_arg_span(n, st, rec), b, o) && !(*o & 3) && vka_gpu_addr(cnt, 4, cb, co) && !(*co & 3);   // PEANUTS: bounded draw ranges + virtual pools
}
// They are not: the count as the CPU reads it now (as before), a draw per record below it
static void mdi_cpu(int indexed, uint64_t ind, uint64_t cnt, uint32_t n, uint32_t st) {
    uint32_t c = 0; if (!cpu_read(cnt, &c, 4)) return;
    VRED_ONCE("indirect-count multi-draw whose records or count are not one buffer range each: its count read on the CPU at replay");
    for (uint32_t i = 0; i < c && i < n; i++) {
        VkBuffer b; VkDeviceSize o; if (!vka_gpu_addr(ind + (uint64_t)i * st, indexed ? 20 : 16, &b, &o) || (o & 3)) continue;   // PEANUTS: virtual pools
        if (indexed) vk.vkCmdDrawIndexedIndirect(g_cb, b, o, 1, 20); else vk.vkCmdDrawIndirect(g_cb, b, o, 1, 16);
    }
}
static int pn_vkb_list_restart_on_cpu(const PnVkbState *d, uint32_t caps, int topo, int itype, int widened, int indirect) {
    uint32_t last = itype == 0 ? 0xff : itype == 1 ? 0xffff : 0xffffffffu, at = d->restart[1];
    if (topo != VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST || !d->restart[0] || at > last) return 0;
    if ((caps & PN_VKB_DRAW_LIST_RESTART) && at == last && !widened && !d->tf_on) return 0;
    if (d->tf_on || indirect) { VRED_ONCE("primitive restart at index %#x in a triangle list %s: not restarted", at, d->tf_on ? "with transform feedback" : "drawn indirectly, which Vulkan does not restart here"); return 0; }
    return 1;
}
static uint32_t pn_rg_restarted_triangles(const uint8_t *src, uint32_t size, uint32_t count, uint32_t restart, uint32_t *out) {
    uint32_t n = 0, have = 0;   // the corners of the triangle begun lie at out[n]
    for (uint32_t i = 0; i < count; i++) {
        uint32_t v = 0; memcpy(&v, src + (size_t)i * size, size);
        if (v == restart) have = 0; else { out[n + have++] = v; if (have == 3) n += 3, have = 0; }
    }
    return n;
}
static int holds(const uint8_t *src, uint32_t size, uint32_t count, uint32_t index) {
    for (uint32_t i = 0; i < count; i++) { uint32_t v = 0; memcpy(&v, src + (size_t)i * size, size); if (v == index) return 1; }
    return 0;
}
static void old_draw(PnVkbState *state, int topo, int expand, const p_draw *dw, const p_draw_idx *di, uint64_t ind, uint64_t mdi, uint32_t mdi_n, uint32_t mdi_st, uint32_t inst, uint32_t binst, int l6, int tfc) {
    struct { struct { uint32_t index; } restart; } d_ = {{state->restart[1]}}, *d = &d_;
    if (di && !expand && pn_vkb_list_restart_on_cpu(state, g_draw_caps, topo, (int32_t)di->itype, !V.idx8 && !di->itype, di->ind || di->mdi_cnt)) expand = 3;
    uint8_t *src = NULL; int have = expand == 3;
    if (have && (src = read_indices(di->ibuf, di->itype, (uint32_t)di->count)) && (di->itype || V.idx8) && !holds(src, 1u << di->itype, (uint32_t)di->count, d->restart.index)) { free(src); expand = 0; }   // no restart in it: drawn in place
    if (expand) {   // quads, a line loop or a triangle list with restarts (3): the indices made here, 32-bit, in scratch memory
        uint32_t count = (uint32_t)(dw ? dw->count : di->count);
        uint32_t nout = (expand == 3 ? count : pn_rg_expanded_count(expand, count));   // PEANUTS: bounded draw ranges
        if (!nout) { if (expand == 1 && count < 4) return; SKIP("expanded draw of %u elements exceeds the Vulkan index count", count); }
        if (di && !have) src = read_indices(di->ibuf, di->itype, count);
        if (di && !src) SKIP("indices at %#llx are not readable: the draw is skipped", (unsigned long long)di->ibuf);
        vka_span s;   // PEANUTS: bounded draw ranges
        if (!vka_scratch(4 * (VkDeviceSize)nout, 4, &s)) { free(src); return; }
        if (expand == 3)
            nout = pn_rg_restarted_triangles(src, 1u << di->itype, count, d->restart.index, (uint32_t *)s.ptr);
        else
            pn_rg_expand_indices(expand, src, di ? 1u << di->itype : 0, dw ? (uint32_t)dw->first : 0, count, (uint32_t *)s.ptr);
        free(src);
        if (!nout) return;   // no whole triangle between the restarts
        ib_bind(s.buf, s.off, 4 * (VkDeviceSize)nout, VK_INDEX_TYPE_UINT32);   // PEANUTS: bounded draw ranges
        int q = l6 == 1 ? pn_vkb_proof_begin(g_cb) : -1;
        vk.vkCmdDrawIndexed(g_cb, nout, inst, 0, di ? di->base_vertex : 0, binst);
        if (q >= 0) pn_vkb_proof_end(g_cb, q);
    } else if (dw) {
        if (ind) { VkBuffer b, cb; VkDeviceSize o, co;
                   VRED_ONCE("indirect draws: outside vertex shaders, the driver segment's base instance (c0 + 0x644) reads the record's, not the GPU's");
                   if (mdi_n) { if (mdi_ranges(ind, mdi, mdi_n, mdi_st, 16, &b, &o, &cb, &co)) vk.vkCmdDrawIndirectCount(g_cb, b, o, cb, co, mdi_n, mdi_st); else mdi_cpu(0, ind, mdi, mdi_n, mdi_st); }
                   else { if (!vka_gpu_addr(ind, 16, &b, &o) || (o & 3)) SKIPU(UNP_INDIRECT, ind, /* PEANUTS: counted + virtual pools */ "indirect draw arguments at %#llx are not in placed guest RAM: skipped", (unsigned long long)ind);
                          vk.vkCmdDrawIndirect(g_cb, b, o, 1, 16); } }
        else {
            if (tfc) vka_tf_begin(g_cb);
            int q = l6 == 1 ? pn_vkb_proof_begin(g_cb) : -1;
            vk.vkCmdDraw(g_cb, (uint32_t)dw->count, inst, (uint32_t)dw->first, binst);
            if (q >= 0) pn_vkb_proof_end(g_cb, q);
            if (tfc) vka_tf_end(g_cb);
        }
    } else {
        VkDeviceSize ibytes;   // PEANUTS: bounded draw ranges
        if (di->itype == NVN_INDEX_TYPE_UNSIGNED_BYTE && !V.idx8) {   // 8-bit indices on a device without them: widened on the CPU
            if (ind) SKIPD(PN_VKB_SKIP_FEATURE, "an indirect draw of 8-bit indices on a device without them: skipped");
            uint8_t *src = read_indices(di->ibuf, 0, (uint32_t)di->count); vka_span s;
            if (!src || !vka_scratch(2 * (VkDeviceSize)di->count + 4, 4, &s)) { free(src); SKIP("8-bit indices at %#llx not readable: skipped", (unsigned long long)di->ibuf); }
            for (int i = 0; i < di->count; i++) ((uint16_t *)s.ptr)[i] = (uint16_t)src[i];
            free(src);
            ibytes = 2 * (VkDeviceSize)di->count;   // PEANUTS: bounded draw ranges
            if (DY.pr) VRED_ONCE("primitive restart with widened 8-bit indices");
            ib_bind(s.buf, s.off, ibytes, VK_INDEX_TYPE_UINT16);
        } else {
            VkBuffer ib = VK_NULL_HANDLE;
            VkDeviceSize io = 0;
            uint64_t want = ind ? UINT64_MAX : (uint64_t)(uint32_t)di->count << di->itype;
            uint64_t run = vka_gpu_addr_run(di->ibuf, want, &ib, &io);   // PEANUTS: bounded index range
            if (!ind && run >= want) tail_bind(PN_VKB_READ_INDEX, di->ibuf, &want, 0, 1u << di->itype, &ib, &io);
            uint32_t how = pn_vkb_index_draw(&IB, &DF, run, ib, io);
            if (how == PN_VKB_INDEX_UNPLACED) SKIPU(UNP_INDEX, di->ibuf, "index buffer at %#llx has no aligned, fully placed index range: skipped", (unsigned long long)di->ibuf);
            ib_set(how);
            ibytes = IB.bytes;
        }
        if (di->ibuf && ibytes) ub_trk_add(PN_VKB_READ_INDEX, di->ibuf, ibytes);
        if (ind) { VkBuffer b, cb; VkDeviceSize o, co;
                   if (mdi_n) { if (mdi_ranges(ind, mdi, mdi_n, mdi_st, 20, &b, &o, &cb, &co)) vk.vkCmdDrawIndexedIndirectCount(g_cb, b, o, cb, co, mdi_n, mdi_st); else mdi_cpu(1, ind, mdi, mdi_n, mdi_st); }
                   else { if (!vka_gpu_addr(ind, 20, &b, &o) || (o & 3)) SKIPU(UNP_INDIRECT, ind, /* PEANUTS: counted + virtual pools */ "indirect draw arguments at %#llx are not in placed guest RAM: skipped", (unsigned long long)ind);
                          vk.vkCmdDrawIndexedIndirect(g_cb, b, o, 1, 20); } }
        else {
            if (tfc) vka_tf_begin(g_cb);
            int q = l6 == 1 ? pn_vkb_proof_begin(g_cb) : -1;
            vk.vkCmdDrawIndexed(g_cb, (uint32_t)di->count, inst, 0, di->base_vertex, binst);
            if (q >= 0) pn_vkb_proof_end(g_cb, q);
            if (tfc) vka_tf_end(g_cb);
        }
    }
    g_draws++;
}
