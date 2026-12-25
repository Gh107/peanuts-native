// The index buffer of a draw as src/drawcall.rs takes it, for today's part of the sums (generate.py --new): BASE has it in vka_draw.c. That drawcall.rs itself does what
// the C did is compared in tests/old_c/compare_drawcall.c.
static PnVkbIndex IB;
static void ib_set(uint32_t how) {
    if (how == PN_VKB_INDEX_BIND) vk.vkCmdBindIndexBuffer(g_cb, IB.buf, IB.at, (VkIndexType)IB.ty);
    else if (how == PN_VKB_INDEX_BIND_RANGE) vk.vkCmdBindIndexBuffer2KHR(g_cb, IB.buf, IB.at, IB.size, (VkIndexType)IB.ty);
}
static void ib_bind(VkBuffer b, VkDeviceSize o, VkDeviceSize size, VkIndexType t) { ib_set(pn_vkb_index_bind(&IB, b, o, size, t, g_draw_caps)); }
// ---- a draw ----
        VkDeviceSize ibytes;
        if (di->itype == NVN_INDEX_TYPE_UNSIGNED_BYTE && !V.idx8) {
            if (ind) SKIP("an indirect draw of 8-bit indices on a device without them: skipped");
            uint32_t *src = read_indices(di->ibuf, 0, (uint32_t)di->count); vka_span s;
            if (!src || !vka_scratch(2 * (VkDeviceSize)di->count + 4, 4, &s)) { free(src); SKIP("8-bit indices at %#llx not readable: skipped", (unsigned long long)di->ibuf); }
            free(src);
            ibytes = 2 * (VkDeviceSize)di->count;
            if (DY.pr) VRED_ONCE("primitive restart with widened 8-bit indices");
            ib_bind(s.buf, s.off, ibytes, VK_INDEX_TYPE_UINT16);
        } else {
            VkBuffer ib = VK_NULL_HANDLE;
            VkDeviceSize io = 0;
            uint64_t run = vka_gpu_addr_run(di->ibuf, ind ? UINT64_MAX : (uint64_t)(uint32_t)di->count << di->itype, &ib, &io);
            uint32_t how = pn_vkb_index_draw(&IB, &DF, run, ib, io);
            if (how == PN_VKB_INDEX_UNPLACED) SKIPU(UNP_INDEX, di->ibuf, "index buffer at %#llx has no aligned, fully placed index range: skipped", (unsigned long long)di->ibuf);
            ib_set(how);
            ibytes = IB.bytes;
        }
        if (di->ibuf && ibytes) ub_trk_add(PN_VKB_READ_INDEX, di->ibuf, ibytes);
