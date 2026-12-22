// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The inputs of src/diag/reference.rs, one section per test there (generate.py)
static uint32_t W[1024];

static void peek(void) {
    flags = PN_DBG_SB_PEEK | PN_DBG_SB_WATCH | PN_DBG_GMEM_REACH;
    live.sb_watch = 1;
    cfg.draw.sb_peek_nkeys = 1;
    cfg.draw.sb_peek_keys[0] = 0xabc;
    cfg.draw.sb_peek_nwords = 3;
    cfg.draw.sb_peek_words[1] = 4;
    cfg.draw.sb_peek_words[2] = 60;
    cfg.draw.gmem_reach_mb = 4;
    for (uint32_t i = 1; i < 128; i++) W[i] = 0x3f800000 + i * 0x100000;
    W[2] = 0x210000, W[3] = 2;   // a pointer the hint finds
    W[8] = 5, W[9] = 9;          // one into no segment
    W[10] = 0, W[11] = 3;        // one past the 6-step search
    put(0x10000, W, 512);
    for (; nchunk < 70; nchunk++) {
        chunk[nchunk].lo = 0x100000000 + nchunk * 0x10000ull;
        chunk[nchunk].hi = chunk[nchunk].lo + 0x8000;
    }
    chunk[nchunk].lo = 0x200200000, chunk[nchunk++].hi = 0x200480000;
    chunk[nchunk].lo = 0x300000000, chunk[nchunk++].hi = 0x300010000;
    vka_res r = {.what = VKA_R_BUF, .desc = 7, .flags = 1, .binding = 5, .addr = 0x10000, .size = 0x200};
    sb_peek_note(0xabc, 5, &r);
    sb_peek_note(0xdef, 5, &r);
    vka_res reader = r;
    reader.binding = 3, reader.flags = 0, reader.addr = 0x10100, reader.size = 0;
    VkDescriptorBufferInfo bound = {.buffer = (VkBuffer)0x77};
    placed_buffer = 0x77;
    sb_watch_use(0xdef, 1, &reader, 0, &bound);
    sb_watch_use(0xdef, 1, &reader, 0, &bound);
    placed_buffer = 0x78;
    sb_watch_use(0xdee, 1, &reader, 0, &bound);
    sb_watch_use(0xdee, 0, &reader, 1, &bound);
    vka_res few = r;
    few.size = 16, few.flags = 0, few.addr = 0x10004, few.binding = 6;
    sb_peek_note(0xabc, 5, &few);
    vka_draw_peek_commit(5);
    W[1] = 0x40490fdb;
    put(0x10000, W, 512);
    submission_done();
}

static void ub(void) {
    flags = PN_DBG_UB_PEEK;
    cfg.draw.ub_peek_nkeys = 1;
    cfg.draw.ub_peek_keys[0] = 0xc0;
    cfg.draw.ub_peek_nwords = 2;
    cfg.draw.ub_peek_words[1] = 8;
    cfg.draw.ub_peek_reread = 1;
    float ramp[64];
    for (int i = 0; i < 64; i++) ramp[i] = (float)i * 0.1f - 1.f;
    put(0x20000, ramp, sizeof ramp);
    vka_res r = {.what = VKA_R_BUF, .desc = 6, .binding = 2, .addr = 0x20000, .size = 96};
    ub_peek_note(0xc0, 1, &r);
    r.addr = 0x999000;
    ub_peek_note(0xc0, 1, &r);
    cfg.draw.ub_peek_words[1] = -4;
    r.addr = 0x20040;
    ub_peek_note(0xc0, 1, &r);
    vka_draw_peek_commit(6);
    submission_done();
}

static void tex(void) {
    flags = PN_DBG_TEX_PEEK;
    cfg.draw.tex_peek_nkeys = 1;
    cfg.draw.tex_peek_keys[0] = 0xaa;
    vka_res r = {.what = VKA_R_TEX, .desc = 1, .binding = 9, .dim = 0x12, .tid = 300, .sid = 4};
    VkImageView made = (VkImageView)1;
    tex_peek(0xaa, 1, &r, made, 0);
    tex_peek(0xaa, 1, &r, made, 0);
    tex_peek(0xbb, 1, &r, NULL, 0);
    vka_res image = r;
    image.dim = 0, image.binding = 10;
    tex_peek(0xaa, 5, &image, made, 1);
    r.binding = 11;
    tex_peek(0xaa, 1, &r, NULL, 0);
    tex_t t = {.serial = 41, .d = {1, 0x25, 1280, 720, 1, 3}, .mem = (void *)0x7000};
    vka_img im = {.serial = 40, .mem = (void *)0x6000, .w = 1280, .h = 720, .layers = 6, .levels = 1};
    rt_peek("colour", 2, &t, &im, 1, 2, 3);
    rt_peek("colour", 2, &t, &im, 1, 2, 3);
    rt_peek("depth", 0, &t, &im, 0, 0, 1);
    t.serial = 42, t.mem = NULL;
    rt_peek("refused colour", 0, &t, NULL, 0, 0, 1);
}

static int ticks;
static void tick(void) {   // the 4,096th tick comes 2.5 s after the first
    clock_ns = 1000 + (++ticks == 4096 ? 2500000000ull : 0);
    ss_tick();
}
static void stats(void) {
    for (int i = 0; ticks < 4096; i++) {
        ss_ent *e = i % 3 ? &g_ss[ss_slot(0x11, 0x33, 0)] : &g_ss[ss_slot(0x22, 0x33, 0x44)];
        e->draws++;
        e->inst += 2;
        if (i % 5) e->verts += 300.0 * 2;
        else e->ind++;
        tick();
        if (i % 2 == 0 || ticks == 4096) continue;
        e->draws++;
        e->joined++;
        e->inst++;
        e->verts += 7;
        tick();
    }
}

static void bisect(void) {
    flags = PN_DBG_BISECT;
    live.bisect_stage = 1;
    live.bisect_mask = 0xf;
    live.bisect_val = 3;
    live.generation = 4;
    vka_shader vertex = {1}, dropped = {0x13};
    vka_shader *sh[VKA_NSTAGE] = {&vertex, &dropped};
    for (int i = 0; i < 100001; i++) bisect_drop(sh);
}

static void rt(void) {
    static ds_t d;
    vka_gkey k;
    memset(&k, 0, sizeof k);
    vka_shader vertex = {0x111}, pixel = {0x222}, mesh = {0x777};
    vka_shader *sh[VKA_NSTAGE] = {&vertex, &pixel};
    fs_t fs = {{0xf, 7}};
    DY.vp.x = 0.5f, DY.vp.y = 720, DY.vp.width = 1280, DY.vp.height = -720, DY.vp.maxDepth = 1;
    DY.sc.offset.x = 1, DY.sc.offset.y = 2, DY.sc.extent.width = 213, DY.sc.extent.height = 120;
    DY.cull = 2, DY.ff = 1, DY.dt = 1, DY.dw = 1, DY.dc = 3, DY.dbe = 1, DY.db[0] = 1.5f, DY.db[2] = -0.25f;
    d.poly.cull = 1;
    k.depth_clamp = 1, k.alpha_func = 7;
    for (int i = 0; i < 8; i++) {
        R.cf[i] = i == 1 ? 0 : 37;
        k.att[i].mask = 0xf, k.att[i].en = 1, k.att[i].src = 6, k.att[i].dst = 7, k.att[i].srca = 1;
    }
    float ramp[64];
    for (int i = 0; i < 64; i++) ramp[i] = (float)(i * 7 % 13) - 6.5f;
    put(0x30000, ramp, sizeof ramp);
    R.ncolor = 8;
    d.nattr = 2;
    d.attr[0] = (va_st){0x22, 4, 0};
    d.attr[1] = (va_st){0x25, 16, 17};
    d.stream[0] = (vs_st){16, 1};
    d.vbuf[0].address = 0x30000, d.vbuf[0].size = 0x100;
    p_draw dw = {.prim = 4, .first = 1, .count = 8, .instances = 1};
    rt_draw(&d, k, sh, &fs, 0, 4, 0, &dw, NULL);

    // past the end of the buffer
    R.ncolor = 1;
    dw.first = 12;
    rt_draw(&d, k, sh, NULL, 0, 4, 0, &dw, NULL);

    // indexed, 16-bit floats with a denormal, an infinity and a negative zero
    uint16_t half[8] = {0x3c00, 0xc000, 0x0001, 0x8001, 0x7c00, 0x3555, 0x8000, 0xfbff};
    uint16_t index16[3] = {0, 1, 2};
    put(0x31000, half, sizeof half);
    put(0x32000, index16, sizeof index16);
    ds_t indexed = d;
    indexed.nattr = 1;
    indexed.attr[0] = (va_st){0x11, 0, 0};
    indexed.stream[0] = (vs_st){4, 0};
    indexed.vbuf[0].address = 0x31000;
    p_draw_idx di = {.prim = 5, .itype = 1, .count = 6, .base_vertex = 1, .instances = 2, .ibuf = 0x32000};
    rt_draw(&indexed, k, sh, &fs, 0, 5, 0, NULL, &di);

    sh[1] = NULL;
    sh[7] = &mesh;
    rt_draw(&d, k, sh, NULL, 1, 9, 0x5000, &dw, NULL);

    // a format that is no float, and the widest vertex
    d.nattr = 1;
    d.attr[0] = (va_st){0x25, 0, 0};
    d.stream[0] = (vs_st){48, 0};
    dw.first = 0, dw.count = 7;
    rt_draw(&d, k, sh, NULL, 0, 4, 0, &dw, NULL);
    zlog_draw(sh, 0, 1);

    // 8- and 32-bit indices
    uint8_t index8[3] = {2, 1, 0};
    uint32_t index32[2] = {1, 0};
    put(0x32010, index8, sizeof index8);
    put(0x32020, index32, sizeof index32);
    sh[1] = &pixel;
    di.itype = 0, di.ibuf = 0x32010;
    rt_draw(&indexed, k, sh, &fs, 0, 5, 0, NULL, &di);
    di.itype = 2, di.ibuf = 0x32020;
    rt_draw(&indexed, k, sh, &fs, 0, 5, 0, NULL, &di);
    sh[1] = NULL;
    zlog_draw(sh, 1, 0);
}

static void scan(const vka_res *r, int n, int draw_textures, const char *spec) {
    vka_img *images[64] = {&an_image, &an_image};
    int bindings[64] = {8, 9}, ids[64] = {5, 5};
    nscanned = 0;
    table = spec;
    texstats_table(NULL, 0xf5, r, n, images, bindings, ids, draw_textures, 64);
}
static void tex_table(void) {
    vka_res r[] = {
        {.what = VKA_R_BUF, .binding = 3, .addr = 0x40000, .size = 0x400},
        {.what = VKA_R_DRV, .binding = 1},
        {.what = VKA_R_BUF, .binding = 2, .addr = 0x41000, .size = 64},
        {.what = VKA_R_TEX, .binding = 8, .tid = 5},
        {.what = VKA_R_BUF, .binding = 4, .addr = 0x42000, .size = 0x400},
    };
    int n = sizeof r / sizeof *r;
    uint32_t records[256], full[256], uniform[16] = {[4] = 0x80000001, 0x12, 0x80010000, 3};
    for (uint32_t i = 0; i < 256; i++) {
        records[i] = i % 8 == 1 ? 0x500000 + i : i % 8 == 2 ? 0 : i;
        full[i] = 0xfffabcde;
    }
    put(0x40000, records, sizeof records);
    put(0x41000, uniform, sizeof uniform);
    put(0x42000, full, sizeof full);
    scan(r, n, 2, "3,1:4,2:7,2:4/5/6,4/8/0/-1");
    scan(r, n, 1, "8,1:99,7:0,2:4,4");
    scan(r, n, 1, "4,1:4,2:7,2:5,-2147483648/-2147483648/-2147483648/28");   // the handles of one record are cut at 200 bytes
}

static void census(void) {
    g_disp_settled = 30, g_disp_saved = 5, vka_disp_cleared = 41;
    for (int k = 0; k < 8; k++) {
        for (int n = 0; n < 10 + k % 4; n++) disp_count(0x100 + k, k == 3 ? 0 : 0x1000 + 16 * k, 8 * k);
    }
    for (int i = 0; i < 300; i++) disp_count(0x9000 + i, 1, 1);   // more than the table holds
    vka_disp_census(60);
    vka_disp_census(60);
    disp_count(1, 2, 3);
    vka_disp_census(60);
    disp_count(1, 0x2000, 3);
    vka_disp_census(62);
}

static void objects(void) {
    flags = PN_DBG_DISP_OBJ;
    cfg.draw.disp_obj_all = 1;
    uint32_t first[8] = {1, 2, 3, 4, 5, 6, 7, 8}, zero[8] = {0}, changed[8] = {9};
    put(0x50000, first, 32);
    put(0x51000, zero, 32);
    vka_res r[3] = {
        {.what = VKA_R_BUF, .desc = 7, .binding = 9, .addr = 0x51000, .size = 64},
        {.what = VKA_R_BUF, .desc = 7, .binding = 4, .addr = 0x50000, .size = 32},
        {.what = VKA_R_BUF, .desc = 6, .binding = 0, .addr = 0x60000, .size = 32},
    };
    for (frame = 1; frame < 601; frame++) {
        r[2].addr = 0x60000 + 256 * (frame % 3);
        dobj_note(0xc5, r, 3);
        if (frame < 100) dobj_note(0xc6, r, 1);
        vka_dobj_census(frame);
    }
    put(0x50000, changed, 32);
    nvn_sync_wait_n[0] = 4;
    nvn_sync_wait_n[4] = 2;
    for (; frame < 1201; frame++) {
        dobj_note(0xc5, r, 3);
        vka_dobj_census(frame);
    }
    vka_dobj_census(1800);
}

static void step(uint32_t bytes, char kind, uint64_t key, uint64_t from, uint64_t to) {
    uint32_t v[2] = {bytes, 2};
    put(0x8000, v, 8);
    if (kind == 's') vka_rw_pre(&cfg);
    else vka_rw_point(&cfg, kind, key, from, to);
}
static void watch(void) {
    flags = PN_DBG_RANGE_WATCH;
    cfg.draw.range_watch_addr = 0x8000;
    cfg.draw.range_watch_len = 8;
    frame = 1;
    step(1, 's', 0, 0, 0);
    step(1, 's', 0, 0, 0);
    step(0x3f800000, 'd', 0xab, 0, 0);
    step(0x3f800000, 'c', 0, 0x10, 0x20);
    step(3, 'c', 0, 0x10, 0x20);
    step(4, 'f', 0, 0, 0x20);
    step(5, 'u', 0, 4, 0x20);
    step(6, 't', 0, 0, 0);
    step(7, 'e', 0, 0, 0);
    vka_rw_commit(9);
    submission_done();
}

int main(void) {
    static const struct { const char *name; void (*run)(void); } sections[] = {
        {"peek", peek}, {"ub", ub}, {"tex", tex}, {"stats", stats}, {"bisect", bisect}, {"rt", rt}, {"table", tex_table}, {"census", census}, {"objects", objects}, {"watch", watch},
    };
    live.log_lines_limit = -1;
    live.range_watch_frames = 3;
    live.bisect_stage = -1;
    frame = 7;
    for (size_t i = 0; i < sizeof sections / sizeof *sections; i++) {
        printf("## %s\n", sections[i].name);
        sections[i].run();
    }
    return 0;
}
