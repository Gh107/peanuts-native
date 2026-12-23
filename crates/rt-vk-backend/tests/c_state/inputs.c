// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The inputs, which ../c_state.rs makes again word by word: a check sum per 1000 records or draws (generate.py)
static uint64_t seed;
static uint32_t rnd(void) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return (uint32_t)(seed * 0x2545f4914f6cdd1d >> 32);
}
static uint32_t below(uint32_t n) { return rnd() % n; }
static uint32_t word(void) {
    static const uint32_t edges[16] = {0, 1, 2, 3, 15, 16, 17, 31, 32, 0xff, 0x100, 0xffff, 0x3f800000, 0x7fffffff, 0x80000000, 0xffffffff};
    uint32_t r = below(20);
    return r < 16 ? edges[r] : rnd();
}
static float real(void) {
    static const float edges[16] = {0, -0.f, 1, -1, 0.5f, 0.25f, 2, 640, 1080, 1920.5f, -32768.5f, 1e9f, 1e-40f, INFINITY, -INFINITY, NAN};
    uint32_t r = below(24);
    return r < 16 ? edges[r] : (float)below(8000) * 0.37f - 900.f;
}
static void begin(uint64_t s) { seed = s, sum = 0xcbf29ce484222325, said = 0; }
static void report(const char *what, int i) {
    put_said();
    if (i % 1000 == 999) printf("%s %d %016llx\n", what, i / 1000, (unsigned long long)sum);
}

static vka_dstate d;
#define PUT(f) put_bytes(&d.f, sizeof d.f)
static void put_state(void) {
    PUT(b.ubo), PUT(b.ssbo), PUT(b.tex), PUT(b.samp), PUT(b.img), PUT(b.push), PUT(b.tex_base), PUT(b.samp_base), PUT(b.tex_first), PUT(b.samp_first), PUT(b.base_instance);
    PUT(b.dispatch), PUT(b.nvn2), PUT(b.samples), PUT(blend), PUT(color), PUT(chmask), PUT(ms), PUT(poly), PUT(ds), PUT(attr), PUT(nattr), PUT(stream), PUT(nstream), PUT(vbuf);
    PUT(st_vmask), PUT(st_wmask), PUT(st_ref), PUT(po), PUT(vp), PUT(dr), PUT(has_vp), PUT(depth_clamp), PUT(vp_sw), PUT(blend_color), PUT(alpha_ref), PUT(restart);
    PUT(rast_discard), PUT(tf_on), PUT(patch), PUT(tf), PUT(inited);
}
static void put_stamps(void) { PUT(s_vfmt), PUT(s_vbuf), PUT(s_ssbo), PUT(s_tex), PUT(s_push), PUT(nattr), PUT(nstream); }

// ---------- State records
static _Alignas(8) uint32_t rec[300];
static uint32_t slot(uint32_t n) { return below(6) ? below(n) : below(2) ? 0xffffffff : 1000; }
static uint32_t record(void) {
    static const uint8_t ops[] = {
        OP_BIND_STATE, OP_BIND_STATE, OP_BIND_VATTR, OP_BIND_VSTREAM, OP_BIND_VBUF, OP_BIND_VBUF1, OP_BIND_UBO, OP_BIND_UBO_SMALL, OP_BIND_SSBO, OP_BIND_TEX, OP_BIND_TEX1, OP_BIND_SAMP,
        OP_BIND_IMG, OP_STENCIL, OP_POLY_OFFSET, OP_VIEWPORTS, OP_DEPTH_RANGE, OP_DEPTH_CLAMP, OP_VP_SWIZZLE, OP_BLEND_COLOR, OP_ALPHA_REF, OP_PUSH_CONST, OP_TF_BIND, OP_TF_STATE,
        OP_PRIM_RESTART, OP_PATCH_SIZE, OP_RAST_DISCARD, OP_DRAW, OP_END, 99,
    };
    uint32_t op = ops[below(sizeof ops)];
    for (int i = 0; i < 300; i++) rec[i] = word();
    switch (op) {
    case OP_BIND_STATE: rec[0] = below(7); break;
    case OP_BIND_VATTR: case OP_BIND_VSTREAM: case OP_BIND_VBUF: case OP_VIEWPORTS: case OP_VP_SWIZZLE:
        rec[0] = slot(18);
        rec[1] = slot(18);
        break;
    case OP_BIND_VBUF1: rec[0] = slot(18); break;
    case OP_BIND_UBO: case OP_BIND_SSBO:
        rec[0] = slot(9);
        rec[1] = slot(18);
        break;
    case OP_BIND_UBO_SMALL:
        rec[0] = slot(9) & 0xffff;
        rec[0] |= slot(18) << 16;
        break;
    case OP_BIND_TEX: case OP_BIND_SAMP: case OP_BIND_IMG: {
        uint32_t table = op == OP_BIND_TEX ? 256 : op == OP_BIND_SAMP ? 128 : 32;
        rec[0] = slot(9);
        rec[1] = slot(table + 2);
        rec[2] = below(3) ? below(4) : slot(op == OP_BIND_SAMP ? 131 : 35);
        rec[3] = 0;
        break; }
    case OP_BIND_TEX1:
        rec[0] = slot(9);
        rec[1] = slot(258);
        if (below(2)) rec[0] |= 0x100;
        if (!below(4)) rec[2] &= 0xfffff;
        if (!below(4)) rec[2] &= 0xfff00000;
        rec[4] = below(5000);
        rec[5] = below(5000);
        break;
    case OP_STENCIL:
        rec[0] = below(5);
        rec[4] = below(4);
        break;
    case OP_PUSH_CONST:
        rec[0] = below(2);
        rec[0] |= below(300) << 16;
        rec[1] = below(3) ? below(40) : below(300);
        break;
    case OP_TF_BIND: rec[0] = below(6) - 1; break;
    case OP_TF_STATE: rec[0] = below(5); break;
    }
    return op;
}
static void records(void) {
    begin(1);
    g_vattr_clear = 1;
    vka_dstate_reset(&d);
    put_state();
    put_stamps();
    uint32_t op = record();
    for (int i = 0; i < 200000; i++) {
        uint32_t next = below(6);   // a new record, else the last one again as it is or with a word changed
        if (next > 1) op = record();
        else if (next == 1) rec[6 + below(8)] = word();
        if (!below(100)) g_vattr_clear ^= 1;
        put((uint32_t)vka_state_op(&d, op, rec));
        put_stamps();
        if (i % 100 == 0) put_state();
        report("records", i);
    }
}

// ---------- Pipeline keys and dynamic state
static struct { int bound, moved, mesh, geometry, index_type, eq_relax, has_sc; uint32_t sampled; VkPrimitiveTopology topology; p_scissor sc; dmsh_vk_entry e, ve[4]; vka_shader fs, other, vs[4]; uint32_t vertex; p_draw_idx di; uint64_t ind; uintptr_t pipe; } in;
static uint64_t blend_state(uint32_t target) {
    static const uint8_t funcs[25] = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0x10, 0x11, 0x12, 0x13, 0x61, 0x62, 0x63, 0x64, 0, 12, 0x14, 0x60, 0x65, 0x7f};
    uint64_t s = target;
    for (int i = 0; i < 4; i++) s |= (uint64_t)(below(3) ? below(2) + 1 : funcs[below(25)]) << (3 + 7 * i);
    for (int i = 0; i < 2; i++) s |= (uint64_t)(below(3) ? 1 : below(8)) << (31 + 3 * i);
    if (!below(3)) s |= (uint64_t)below(64) << 37;
    if (!below(3)) s |= (uint64_t)1 << 43;
    if (!below(8)) s |= (uint64_t)below(4) << 44;
    return s;
}
static void box_reset(void) {
    R.bc_full = 0;
    R.bc_x0 = R.full_w;
    R.bc_y0 = R.full_h;
    R.bc_x1 = R.bc_y1 = 0;
}
static void change(void) {
    uint32_t what = below(64), i, w;
    uint64_t q;
    switch (what) {
    case 0: case 1: case 2: case 3: case 4: case 5:
        i = below(8);
        q = blend_state(i);
        memcpy(&d.blend[i], &q, 8);
        break;
    case 6: w = rnd() & 0xffff; memcpy(&d.color, &w, 4); break;
    case 7: d.chmask.mask = below(3) ? 0xffffffff : rnd(); break;
    case 8: w = rnd() & 0xff; memcpy(&d.poly, &w, 4); break;
    case 9: case 10:
        q = rnd();
        q |= (uint64_t)(rnd() & 0x7f) << 32;
        if (!below(3)) q = (q & ~(uint64_t)0x3c) | 3 << 2;
        memcpy(&d.ds, &q, 8);
        break;
    case 11: d.ms.a2c = (uint8_t)below(3); break;
    case 12: d.patch = (int)below(40); break;
    case 13: d.depth_clamp = (int)below(2); break;
    case 14: R.ncolor = below(9); break;
    case 15: case 16: i = below(8); R.cf[i] = below(4) ? VK_COLOR_FORMAT : 0; break;
    case 17: case 18: i = below(8); R.ckind[i] = (uint8_t)below(4); break;
    case 19: R.samples = 1u << below(4); break;
    case 20: R.df = below(3) ? 126 : 0; R.sf = below(2) ? 130 : 0; break;
    case 21: in.e.fout_mask = (uint8_t)rnd(); break;
    case 22: in.e.uint_mask = (uint8_t)(below(2) ? rnd() : in.e.fout_mask); break;
    case 23: in.e.fout_types = (uint16_t)(below(2) ? 0 : rnd()); break;
    case 24: in.e.flags = (uint16_t)rnd(); break;
    case 25: i = below(8); in.fs.fcomp[i] = (uint8_t)(below(3) ? 0xf : below(16)); break;
    case 26: modules = rnd() & 0x1f; break;
    case 27: in.bound = below(8) != 0; break;
    case 28: in.mesh = below(6) == 0; break;
    case 29: in.topology = (VkPrimitiveTopology)below(11); break;
    case 30:
        w = rnd();
        V.fill_lines = w & 1, V.depth_clamp = w >> 1 & 1, V.logic_op = w >> 2 & 1, V.dual_src = w >> 3 & 1, V.depth_bias_clamp = w >> 4 & 1, V.fb_loop = w >> 5 & 1;
        break;
    case 31: w = rnd(); depth_zero = w & 1, origin_ll = w >> 1 & 1, queue_origin_ll = w >> 2 & 1; break;
    case 32: live.blend_copy = below(4) != 0; break;
    case 33: g_claim_words = below(2); in.moved = below(10) == 0; break;
    case 34: d.has_vp = below(8) != 0; for (i = 0; i < 4; i++) d.vp[0][i] = real(); break;
    case 35: i = below(4); d.vp[0][i] = real(); break;
    case 36:
        w = below(3);
        for (i = 0; i < 4; i++) d.vp_sw[0][i] = (uint8_t)(w == 2 ? below(8) : w == 1 && i == 1);
        break;
    case 37: d.dr[0] = real(); d.dr[1] = real(); break;
    case 38: R.area.offset.x = (int)below(64); R.area.offset.y = (int)below(64); R.area.extent.width = below(5000); R.area.extent.height = below(5000); break;
    case 39: R.full_w = below(5000); R.full_h = below(5000); break;
    case 40: R.rsc = below(3) == 0; R.rsf = 0.25f * (float)(1 + below(12)); break;
    case 41: in.has_sc = below(4) != 0; in.sc.x = (int)below(6000) - 500; in.sc.y = (int)below(6000) - 500; in.sc.w = (int)below(6000) - 200; in.sc.h = (int)below(6000) - 200; break;
    case 42: in.geometry = below(6) == 0; break;
    case 43: R.nci = below(4) != 0; break;
    case 44: d.rast_discard = below(8) == 0; break;
    case 45: i = below(2); d.st_vmask[i] = rnd() & 0xff; break;
    case 46: i = below(2); d.st_wmask[i] = rnd() & 0xff; break;
    case 47: i = below(2); d.st_ref[i] = rnd() & 0xff; break;
    case 48: d.po.factor = real(); d.po.units = real(); d.po.clamp = real(); break;
    case 49: i = below(4); d.blend_color[i] = real(); break;
    case 50: d.restart.on = below(2); w = below(4); d.restart.index = w == 0 ? 0xff : w == 1 ? 0xffff : w == 2 ? 0xffffffff : 5; break;
    case 51: in.index_type = (int)below(4) - 1; break;
    case 52: live.depth_eq_relax = (int)below(3) - 1; defaults.depth_eq_relax = below(2) != 0; in.eq_relax = below(4) == 0; break;
    case 53: live.depth_off_op = (int)below(3) - 1; break;
    case 54: in.sampled = below(8); break;
    case 55: R.dloop = 0; break;
    case 56: live.oq_sysmem = below(4); defaults.oq_sysmem = below(2) != 0; query_begins = (int)below(2); R.oqsys = 0; break;
    case 57: g_dyn_filter = below(6) != 0; break;
    case 58: DY.valid = 0; break;
    case 59: ds_forget(); break;
    case 60: DY.fbl = ~0u; break;
    case 61: box_reset(); break;
    case 62: in.fs.key = rnd(); break;
    }
}
static void hook(uint64_t vs, uint64_t vb, uint32_t stride, uint64_t ib, int itype, int32_t bv, int32_t first, int32_t count, float w, float h) {
    put(stride);
    put((uint32_t)itype);
    put_float(w);
    put_float(h);
}
static void draws(const char *what, int n, int hooks) {
    begin(2);
    memset(&in, 0, sizeof in);
    memset(&R, 0, sizeof R);
    DY.valid = 0;
    memset(&V, 0, sizeof V);
    vka_dstate_reset(&d);
    live.blend_copy = 1, live.depth_eq_relax = live.depth_off_op = -1;
    g_dyn_filter = 1;
    in.bound = 1, in.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, in.index_type = -1;
    R.ncolor = 1, R.cf[0] = VK_COLOR_FORMAT, R.samples = 1, R.rsf = 1, R.full_w = R.area.extent.width = 1920, R.full_h = R.area.extent.height = 1080;
    static const vka_shlib lib;
    for (int i = 0; i < n; i++) {
        for (uint32_t k = below(5); k; k--) change();
        if (hooks) {
            // the C compares the hook's viewport with the draw's by its bits, and the sign of a NaN an operation gives is the compiler's: none here
            for (int j = 0; j < 4; j++) if (!isfinite(d.vp[0][j])) d.vp[0][j] = 1;
            vka_vertex_hook = below(2) ? hook : NULL;
            d.nattr = (int)below(2);
            vka_vp_adjust.on = (int)below(2);
            vka_vp_adjust.fx = real(), vka_vp_adjust.fy = real(), vka_vp_adjust.kx = real(), vka_vp_adjust.ky = real();
        }
        in.fs.e = &in.e, in.fs.lib = &lib;
        g_fs_sub = in.moved ? &in.fs : NULL;
        in.other.e = &in.ve[0];   // (reads no vertex input)
        vka_shader *sh[VKA_NSTAGE] = {&in.other, in.bound ? &in.fs : NULL, in.geometry ? &in.other : NULL};
        p_draw dw = {.count = 3};
        p_draw_idx di = {.itype = in.index_type, .count = 3};
        int indexed = !in.mesh && in.index_type >= 0;
        take_caps();
        draw(&d, sh, in.mesh, in.topology, in.eq_relax, in.sampled, &in.sc, in.has_sc, indexed ? NULL : &dw, indexed ? &di : NULL, 0, VK_NULL_HANDLE);
        put_bytes(&R.bc_full, 20);
        put((uint32_t)R.dloop);
        put((uint32_t)R.oqsys);
        put(notes);
        put((uint32_t)DY.valid);
        report(what, i);
    }
}

// ---------- Vertex input, vertex and index buffers, among the changes above
static uint64_t next_stamp = (uint64_t)1 << 40;
static uint64_t guest_addr(void) {   // in or near a segment, or none
    static const uint64_t near[8] = {0, 0, 1, 2, 4, 6, 0x40, 0x100};
    uint32_t s = below(5);
    uint64_t a = s < 4 ? segs[s].lo : below(2) ? 0 : 0xffffff0000000000;
    a += near[below(8)];
    if (!below(3)) a += below(0x5000);
    return a;
}
static uint64_t guest_size(void) {
    uint32_t k = below(8);
    return k == 0 ? 0 : k == 1 ? 0xffffffffffffffff : k == 2 ? rnd() : below(0x3000);
}
static uint32_t attribute(void) {
    static const uint8_t packed[4] = {0x3d, 0x69, 0x3f, 0x9a};
    uint32_t k = below(8);
    uint32_t w = k < 3 ? 1 + below(0x30) : k < 5 ? 0x51 + below(0x18) : k == 5 ? packed[below(4)] : k == 6 ? 0 : below(256);
    w |= (below(4) ? below(64) : rnd() & 0x7ffff) << 8;
    return w | (below(2) ? below(4) : below(32)) << 27;
}
static void remap(uint32_t i) {   // segments 0 and 1 follow each other when both are long
    segs[i].lo = 0x100000 + 0x2000 * (uint64_t)i;
    segs[i].len = below(3) ? 0x2000 : below(0x2000) + 1;
    segs[i].at = below(3) ? 0x1000 * below(4) : below(64);
    segs[i].placed = below(6) != 0;
    segs[i].lazy = below(4) == 0;
}
static void change_vertex(void) {
    uint32_t what = below(40), i, w;
    int stamped = below(16) != 0;   // (the records always do: without, what is kept has to be the same old one)
    switch (what) {
    case 0: case 1: case 2: case 3: i = below(16); w = attribute(); memcpy(&d.attr[i], &w, 4); if (stamped) d.s_vfmt = ++next_stamp; break;
    case 4: d.nattr = (int)below(18); if (stamped) d.s_vfmt = ++next_stamp; break;
    case 5: case 6: case 7:
        i = below(16);
        d.stream[i].stride = word();
        d.stream[i].divisor = below(2) ? 0 : word();
        if (stamped) d.s_vfmt = ++next_stamp;
        break;
    case 8: case 9: case 10: case 11: case 12: case 13:
        i = below(16);
        d.vbuf[i].address = guest_addr();
        d.vbuf[i].size = guest_size();
        if (stamped) d.s_vbuf = ++next_stamp;
        break;
    case 14: for (i = 0; i < 16; i++) d.vbuf[i].address = guest_addr(), d.vbuf[i].size = guest_size(); d.s_vbuf = ++next_stamp; break;
    case 15: for (i = 0; i < 16; i++) w = attribute(), memcpy(&d.attr[i], &w, 4); d.s_vfmt = ++next_stamp; break;
    case 16: case 17: remap(below(4)); if (below(2)) gen_seg++; else gen_sparse++; break;
    case 18: remap(below(4)); break;   // (without a word: what is kept is stale)
    case 19: if (below(2)) gen_seg++; else gen_sparse++; break;
    case 20: case 21: case 22: in.vertex = below(4); break;
    case 23: case 24:
        i = below(4);
        w = below(3);
        in.ve[i].vin_mask = w == 0 ? rnd() : w == 1 ? rnd() & 0xffff : rnd() & 0xf;
        in.ve[i].vin_types = below(3) ? 0 : rnd();
        in.ve[i].vin_types *= 0x100000001;
        break;
    case 25: V.divisor = (int)below(2); V.vin_scaled_cvt = (int)below(2); break;
    case 26: V.idx8 = (int)below(2); vk.vkCmdBindIndexBuffer2KHR = below(2) ? bind_index_range : NULL; break;
    case 27: { static const uint32_t max[8] = {8, 16, 17, 20, 32, 33, 64, 4096}; V.max_vin_bindings = max[below(8)]; break; }
    case 28: live.vin_skip = below(4) != 0; live.vb_filter = below(4) != 0; break;
    case 29: case 30: vka_dyn_invalidate(); break;
    case 31: case 32: in.pipe = 1 + below(3); break;
    case 33: case 34: in.di.ibuf = guest_addr(); break;
    case 35: case 36: w = below(4); in.di.count = (int32_t)(w == 0 ? word() : 1 + below(0x900)); break;
    case 37: in.di.itype = (int)below(3); break;
    case 38: in.ind = below(3) == 0 ? 0x5000 : 0; break;
    case 39: in.index_type = in.index_type < 0 ? 0 : -1; break;
    }
}
static void vertices(const char *what, int dynamic) {
#ifdef NEW
    #define COUNTS {VX.description_kept, VX.described, VX.bound_kept, VX.bound}
#else
    #define COUNTS {g_vin_kept, g_vin_built, g_vb_kept, g_vb_bound}
#endif
    begin(4 + dynamic);
    guest = 1;
    memset(&in, 0, sizeof in);
    memset(&R, 0, sizeof R);
    memset(&V, 0, sizeof V);
    memset(&live, 0, sizeof live);
    memset(&defaults, 0, sizeof defaults);
    modules = 0, depth_zero = origin_ll = queue_origin_ll = query_begins = 0, g_claim_words = 0;
    vka_dyn_invalidate();
    vka_dstate_reset(&d);
    live.blend_copy = 1, live.depth_eq_relax = live.depth_off_op = -1, live.vin_skip = 1, live.vb_filter = 1;
    g_dyn_filter = 1;
    vk.vkCmdBindIndexBuffer2KHR = bind_index_range;
    V.vin_dyn = dynamic, V.divisor = 1, V.idx8 = 1, V.max_vin_bindings = 32;
    in.bound = 1, in.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, in.index_type = 0, in.di.count = 3, in.pipe = 1;
    R.ncolor = 1, R.cf[0] = VK_COLOR_FORMAT, R.samples = 1, R.rsf = 1, R.full_w = R.area.extent.width = 1920, R.full_h = R.area.extent.height = 1080;
    for (uint32_t i = 0; i < 4; i++) remap(i), in.ve[i].vin_mask = 0xff >> i;
    static const vka_shlib lib;
    const uint64_t was[4] = COUNTS;
    for (int i = 0; i < 100000; i++) {
        for (uint32_t k = below(4); k; k--) change_vertex();
        if (!below(6)) change();
        in.fs.e = &in.e, in.fs.lib = &lib;
        for (uint32_t k = 0; k < 4; k++) in.vs[k].e = &in.ve[k], in.vs[k].key = 0x1000 + k;
        g_fs_sub = in.moved ? &in.fs : NULL;
        vka_shader *sh[VKA_NSTAGE] = {&in.vs[in.vertex], in.bound ? &in.fs : NULL, in.geometry ? &in.other : NULL};
        p_draw dw = {.count = 3};
        p_draw_idx di = in.di;
        if (di.itype == 0 && !V.idx8 && !in.ind) di.count = 1 + (di.count & 0x3ff);   // (widened on the CPU, into the scratch memory)
#ifdef NEW
        g_vtx_host = (PnVkbVertexHost){V.max_vin_bindings, g_zero.buf, g_zero.off, g_vdef.buf, g_vdef.off, vtx_place};
#endif
        int indexed = !in.mesh && in.index_type >= 0;
        take_caps();
        draw(&d, sh, in.mesh, in.topology, in.eq_relax, in.sampled, &in.sc, in.has_sc, indexed ? NULL : &dw, indexed ? &di : NULL, in.ind, (VkPipeline)in.pipe);
        if (!below(16)) {   // indices of the replay's own: quads, a mesh draw through compute
            uint32_t at = below(3), n = below(4);
            ib_bind((VkBuffer)0x202, 256 * at, n ? 24 * n : VK_WHOLE_SIZE, VK_INDEX_TYPE_UINT32);
        }
        const uint64_t now[4] = COUNTS;
        for (int k = 0; k < 4; k++) put((uint32_t)(now[k] - was[k]));
        report(what, i);
    }
    guest = 0;
}

// ---------- What stays in C: programs, pools, handles read from guest memory
static void put_program(const prog_t *p, const prog_snap_t *made) {
    uint64_t at = (uint64_t)((const char *)p - (const char *)d.pown), n = sizeof d.pown;
    put(!p ? 0 : at < n ? 100 + (uint32_t)(at / sizeof *made) : 200 + (uint32_t)((const char *)p - (const char *)made) / (uint32_t)sizeof *made);
    if (p) put((uint32_t)p->serial);
}
static void programs(void) {
    static prog_snap_t made[4];
    static vka_dstate other;
    begin(3);
    vka_dstate_reset(&d);
    for (int i = 0; i < 50000; i++) {
        uint32_t k = below(5);
        if (k < 2) {
            uint32_t m = below(5);
            p_bind_program b = {.stages = (int)(rnd() & 0xff)};
            if (m < 4) {
                made[m].p.magic = below(4) ? PROG_SNAP_MAGIC : PROG_MAGIC;
                made[m].p.serial = rnd() >> 8;
                b.prog = &made[m].p;
            }
            put((uint32_t)vka_state_op(&d, OP_BIND_PROGRAM, &b));
        } else if (k == 2) {
            uint32_t tex = below(2);
            p_set_pool a = {.pool = (const void *)(uintptr_t)below(64)};
            put((uint32_t)vka_state_op(&d, tex ? OP_SET_TEX_POOL : OP_SET_SAMP_POOL, &a));
        } else if (k == 3) {
            memcpy(&other, &d, sizeof d);
            vka_dstate_moved(&other, &d);
            memset(&d, 0x55, sizeof d);
            memcpy(&d, &other, sizeof d);
            vka_dstate_moved(&d, &other);
        } else {
            p_bind_handles b = {.stage = (int)below(9), .first = (int)below(250), .n = (int)below(34) - (int)below(2)};
            for (int j = 0; j < 32; j++) b.h[j] = rnd();
            b.defer = below(4) != 0;
            if (below(8)) b.src = 0x1000 + 4 * (uint64_t)below(8);
            memory_seed = below(8);
            put((uint32_t)vka_state_op(&d, OP_BIND_TEX, &b));
        }
        for (int st = 0; st < VKA_NSTAGE; st++) put_program(d.bst[st], made);
        put_program(d.cprog, made);
        put_stamps();
        if (i % 20 == 0) put_state();
        report("programs", i);
    }
}

#ifdef NEW   // the lines Rust writes
static void new_log(const char *text) { VLOG("%s", text); }
static void new_red(const char *text) { VRED("%s", text); }
#endif
int main(void) {
#ifdef NEW
    static const PnVkbDiagHost host = {.log = new_log, .red = new_red, .red_repeat = vka_red_repeat};
    pn_vkb_diag_init(&host);
#endif
    records();
    draws("draws", 300000, 0);
    vertices("vertex", 1);
    vertices("static", 0);
    draws("hooks", 100000, 1);
    programs();
    return 0;
}
