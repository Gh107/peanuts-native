// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The inputs of sums.txt (generate.py): what a game and the draws ask of the samplers and the buffer textures, at random and at the edges
static uint64_t seed = 1;
static uint32_t rnd(void) {
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    return (uint32_t)(seed * 0x2545f4914f6cdd1d >> 32);
}
static uint32_t below(uint32_t n) { return rnd() % n; }
static float real(void) {
    static const float edges[] = {0.0f, -0.0f, 1.0f, -1.0f, 0.25f, 0.24f, 0.5f, 0.51f, 1.5f, 2.0f, 3.0f, 15.0f, 16.0f, 31.0f, 1000.0f, -16.0f, 1e9f, 1e-40f, __builtin_inff(),
                                  -__builtin_inff(), __builtin_nanf("")};
    uint32_t r = below(28);
    return r < 21 ? edges[r] : (float)below(64) * 0.25f;
}
static samp_par sampler(void) {
    samp_par p = {.minf = below(6), .magf = below(2), .ws = below(9), .wt = below(9), .wr = below(9), .cmp_mode = below(3) == 0, .cmp_func = below(10)};
    if (below(4) == 0) p.reduction = below(4);
    if (below(6)) {   // most of a game's: a few kinds
        p.ws = p.wt = p.wr = below(2) ? 1 : 7;
        p.cmp_func = 0;
        p.lod_max = 1000;
        p.aniso = 1 + (float)below(3);
        return p;
    }
    p.lod_min = real(), p.lod_max = below(3) ? real() : p.lod_min, p.lod_bias = real(), p.aniso = real();
    if (isnan(p.lod_min)) p.lod_min = 0;   // a range in order: what becomes of another one is a rule of today (rt-texture views.rs lod_range), not of the old C
    if (!(p.lod_max >= p.lod_min)) p.lod_max = p.lod_min;
    for (int i = 0; i < 4; i++) p.border[i] = real();
    if (below(16) == 0) memset(&p, 0, sizeof p);
    if (below(16) == 0) p.minf = 6 + below(200), p.magf = below(255);
    return p;
}
static int sampler_id(void) {
    static const int edges[] = {0, -1, 1, 255, 256, 257, 511, 512, 4095, 4096, 32767, 32768, INT32_MAX, INT32_MIN};
    return below(12) == 0 ? edges[below(14)] : (int)below(below(4) ? 300 : 5000);
}
static void samplers(void) {
    int id = sampler_id(), pin = 77, n = -5;
    VkFormat f = below(5) == 0 ? VK_FORMAT_UNDEFINED : (VkFormat)(37 + below(90));
    switch (below(12)) {
    case 0:
    case 1: {
        samp_par p = sampler();
        gpb_reg_samp(id, &p);
        break;
    }
    case 2: put(fb_pin_of(id)); break;
    case 3: {
        char text[400];
        memset(text, 'x', sizeof text);
        vka_samp_peek(id, text, below(3) ? sizeof text : 1 + below(100));
        put_text(text);
        break;
    }
    case 4: {
        samp_par p;
        memset(&p, 0x55, sizeof p);
        put(vka_cap_sreg(id, &p, below(2) ? &n : NULL));
        put(n);
        for (int i = 0; i < 10; i++) put(((const uint32_t *)&p)[i]);
        break;
    }
    case 5: if (below(8) == 0) write_slots(below(3) ? 32768 : 200); break;
    case 6: put64((uintptr_t)vka_samp_default()); break;
    case 7: put64((uintptr_t)vka_samp_id_rec(id, f)); break;
    default:
        put64((uintptr_t)samp_id(id, f, &pin));
        put(pin);
    }
}
static void texture(void) {   // the game registers a buffer texture, or gives one up
    static const uint32_t edges[] = {0, 1, 2, 4095, 4096, 4097, 16383, 16384, 16385, 32768, 65536, 65537, 1052640, 268435456, 268435457, UINT32_MAX - 16383};   // (past the last the C overflowed to an image of height 0: refused now)
    int id = 1 + (int)below(TEXTURES - 1);
    if (below(12) == 0) { textures[id].addr = 0; return; }
    textures[id].addr = 0x10000000ull + ((uint64_t)below(4096) << 14) + (below(6) == 0 ? below(64) : 0);
    textures[id].elems = below(4) == 0 ? edges[below(16)] : 1 + below(40000);
    static const int plain[] = {0x25, 0x38, 0x1F, 0x01, 0x23, 0x30};
    textures[id].format = below(4) ? plain[below(6)] : (int)below(0xA0);
}
static void formats(void) {
    static const int edges[] = {-1, 0, 255, 256, 511, 512, 513, 0x10025, INT32_MAX, INT32_MIN};
    static const int depth[] = {0x35, 0x36, 0x37, 0x38, 0x33, 0x34};
    uint32_t r = below(16);
    int nf = r == 0 ? edges[below(10)] : r < 6 ? 0x40 + (int)below(18) : r < 8 ? depth[below(6)] : (int)below(0xA0);
    vka_fmt f = {0};
    int ok = vka_fmt_of(nf, &f);
    put(ok);
    if (ok) { put(f.vk); put(f.view); put(f.kind); put(f.srgb); put(f.bpb); put(f.bw); put(f.bh); }
    VkFormat v = (VkFormat)(below(8) ? below(185) : 1000156000 + below(40));
    put(feats(v));
    put(buf_feats(v));
}
static void buffers(void) {
    static const uint8_t dims[] = {0, 1, 0x40, 0x81, 2, 3, 5, 8, 9, 17, 33};
    int id = below(20) == 0 ? (int)below(3) - 1 : 1 + (int)below(TEXTURES - 1);
    uint8_t dim = dims[below(3) ? below(4) : below(11)];
    VkCommandBuffer cb = (VkCommandBuffer)(uintptr_t)(below(30) == 0 ? 0 : 0x40);
    VkFormat f = 12345;
#ifdef NEW
    buffer_registered(id);
#endif
    switch (below(14)) {
    case 0: texture(); break;
    case 1: frame += below(3); retire_fence++; break;
    case 2: if (below(200) == 0) atomic_fetch_add(&vka_seg_gen, 1); break;
    case 3: vka_tbuf_wrote(0x10000000ull + ((uint64_t)below(4096) << 14), below(8) ? 1 + below(1 << 16) : (uint64_t)rnd() << 32); break;
    case 4: if (below(20) == 0) run_pending(); break;
    case 5:
    case 6:
    case 7: put64((uintptr_t)vka_tbuf_view(id, below(3) == 0)); break;
    default: {   // as a draw does it: what is pending is copied, then bound
        int pending_now = vka_tbuf_pending(id, dim);
        put(pending_now);
        if (pending_now || below(10) == 0) vka_tbuf_refresh(id, dim, cb);
        put(vka_tbuf_pending(id, dim));
        put64((uintptr_t)vka_tbuf_image_view(id, dim, below(4) ? &f : NULL));
        put(f);
    }
    }
}
// One texture and a read of it. checked: its Vulkan calls count too, unless a copy was begun and not waited for: the C submitted such a one without waiting
static void read_one(int checked) {
    static const int targets[] = {1, 1, 1, 1, 2, 2, 4, 8, 9, 0, 3}, fmts[] = {0x25, 0x25, 0x01, 0x0D, 0x29, 0x2E, 0x42, 0x44, 0x4D, 0x79, 0x7D, 0x19, 0, 0xFF};
    tex_t t = {.serial = below(1000), .d = {.target = targets[below(11)], .format = fmts[below(14)], .width = 1 + below(70), .height = 1 + below(70), .depth = 1, .levels = 1 + below(4)}};
    if (t.d.target == 2) t.d.depth = 1 + below(12);
    if (t.d.target == 4 || t.d.target == 9) t.d.depth = checked ? 6 : 70;
    if (t.d.target == 3) t.d.height = 4;
    if (below(5) == 0) t.d.flags = below(2) ? NVN_TEXTURE_FLAGS_LINEAR : NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET, t.d.stride = below(3) ? 0 : below(3) * 512;
    if (below(6) == 0) t.d.pkg_block_h = 1 + below(5);
    uint32_t order = below(4) == 0;
#ifdef NEW
    nvn_tex_layout(&t.d, order, &t.L);
#else
    nvn_gob_switch2 = (int)order;
    nvn_tex_layout(&t.d, &t.L);
#endif
    t.mem = below(12) ? malloc(t.L.size + 1) : NULL;
    for (uint64_t i = 0; t.mem && i < t.L.size; i++) t.mem[i] = (uint8_t)(rnd() >> 7);
    if (below(9) == 0) t.pool = &sparse;
    int bw = 1, bh = 1, bpb = nvn_fmt_bpb(t.d.format, &bw, &bh), is3d = t.d.target == 2, is1d = t.d.target == 0 || t.d.target == 3;
    unsigned level = below(3) ? 0 : below(5), layer = is3d ? 0 : below(3) ? 0 : below(7);
    uint32_t w = t.d.width >> level ? t.d.width >> level : 1, h = is1d ? 1 : t.d.height >> level ? t.d.height >> level : 1, nz = is3d ? t.d.depth >> level ? t.d.depth >> level : 1 : t.L.layers;
    NVNcopyRegion r = {.width = 1 + (int)below(w), .height = (int)below(h + 1)};
    if (below(3)) r.xoffset = (int)below(w) / bw * bw, r.yoffset = (int)below(h) / bh * bh, r.width = (int)w - r.xoffset, r.height = (int)h - r.yoffset;
    else r.xoffset = (int)below(w - r.width + 1), r.yoffset = (int)below(h - (r.height ? r.height : 1) + 1);
    r.zoffset = nz > layer && below(2) ? (int)below(nz - layer) : 0;
    r.depth = nz > layer + (uint32_t)r.zoffset ? (int)below(nz - layer - (uint32_t)r.zoffset + 1) : 1;
    if (!checked) r.zoffset = 0, layer = 0, r.depth = (int)nz;
    if (below(14) == 0) *(int *[]){&r.xoffset, &r.yoffset, &r.zoffset, &r.width, &r.height, &r.depth}[below(6)] = (int)below(90) - 10;
    if (is1d && r.height > 1) r.height = 1;   // (rows past the one a 1D level has were whatever the C's malloc gave)
    if (is1d && r.yoffset > 0) r.yoffset = 0;
    has_image = below(4) != 0;
    VkImage r_img = (VkImage)(uintptr_t)(0x7000 + below(9));
    int r_samples = (int)(below(20) ? 1 : 4), r_gpu_owned = (int)(below(5) != 0), r_layers = (int)(checked || below(2) ? t.L.layers : 1), r_aspect = (int)(below(20) ? VK_IMAGE_ASPECT_COLOR_BIT : VK_IMAGE_ASPECT_DEPTH_BIT), r_base = (int)(below(12) == 0), r_rsc = (int)(below(4) ? 0 : 1 + (below(6) == 0));   // (one after another: C leaves the order of an initializer open)
    image = (vka_img){.img = r_img, .d = t.d, .samples = r_samples, .gpu_owned = r_gpu_owned, .levels = t.d.levels, .layers = r_layers, .aspect = r_aspect, .base = r_base, .rsc = r_rsc};
    image.f.vk = 37 + below(60), image.f.bpb = below(15) ? bpb : 4, image.f.bw = bw, image.f.bh = bh;
    int rh = r.height > 0 ? r.height : 1, rd = r.depth > 0 ? r.depth : 1;
    size_t wb = r.width > 0 && bpb ? (size_t)((r.width + bw - 1) / bw) * (size_t)bpb : 1, hb = (size_t)(rh + bh - 1) / (size_t)bh, row = wb + (below(3) ? 0 : below(40)), slice = row * hb + (below(3) ? 0 : below(99));
    size_t n = slice * (size_t)(rd - 1) + row * (hb - 1) + wb;
    uint8_t *out = malloc(n);
    memset(out, 0x5A, n);
    uint64_t calls = sum;
    begun = waited = 0;
    gpb_read_texels(&t, level, layer, &r, out, row, slice);
    if (!checked || (begun && !waited)) sum = calls;
    for (size_t i = 0; i < n; i++) put(out[i]);
#ifdef NEW
    // A timed-out copy owns exactly one reference until the next successful idle.
    // Compare any other holds against the original synchronous reader.
    if (held != pending_read) abort();
    put(held - pending_read);
#else
    put(held);
#endif
    count[6] += waited;
    count[7]++;
    nreads++;
    free(out);
    free(t.mem);
}
static void first_use(void) {   // a texture's first use, in a pool and with rules of any kind; most storages are small, zeros or not
    static const uint32_t flags[] = {0, 0, 0, NVN_TEXTURE_FLAGS_IMAGE, NVN_TEXTURE_FLAGS_COMPRESSIBLE, NVN_TEXTURE_FLAGS_SPARSE, NVN_TEXTURE_FLAGS_SPARSE, NVN_TEXTURE_FLAGS_LINEAR,
                                     NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET, NVN_TEXTURE_FLAGS_SPARSE | NVN_TEXTURE_FLAGS_COMPRESSIBLE};
    static const unsigned pools[] = {0x24, 0x24, 0x24, 0x22, 0x21, 0xa4, 0x224, 0x4, 0xe2, 0x22};
    static pool_t pool;
    tex_t t = {.serial = below(100000), .mem = below(20) ? storage : NULL, .pool = below(10) ? &pool : NULL, .has_layout = below(8) == 0,
               .d = {.target = below(6) ? 1 : (int)below(11), .format = below(3) ? 0x25 : 0x41 + (int)below(16), .flags = (int)flags[below(10)], .samples = below(15) ? (int)below(2) : 4,
                     .width = 1 + below(99), .height = 1 + below(99), .depth = 1 + below(4), .levels = 1 + below(5)}};
    t.L.size = 1 + below(below(4) ? 200 : sizeof storage);
    memset(storage, 0, t.L.size);
    if (below(2)) storage[below((uint32_t)t.L.size)] = 1 + (uint8_t)below(255);
    asked = (__typeof__(asked)){
        .live = below(20) != 0, .sparse = below(12) == 0, .flushed = below(5) == 0, .tracked = below(6) != 0, .video = below(12) == 0, .image_at = below(6) == 0, .image_over = below(6) == 0,
        .overlay = below(10) ? 0 : 1 + (int)below(2), .nvn2 = below(3) == 0, .follow = (int)below(3), .key_dirty = below(4) == 0, .key_flush = below(3) == 0, .sampled = below(3) != 0,
        .copied = below(4) == 0, .zero_log = below(2), .pool_flags = pools[below(10)], .unmapped = below(5) ? 0 : below(16),
        .tex = {.sparse_plain_track = below(6) != 0, .sparse_plain_all = (int)below(3) - 1, .zerolog_limit = 12, .img_family = asked.tex.img_family}, .dev = asked.dev};
    if (t.pool && asked.sparse) t.pool = &sparse;
    atomic_store(&live.tex_track, below(8) != 0);
    vka_fmt f = {.kind = below(12) ? (uint8_t)below(3) : 3 + (uint8_t)below(3), .bpb = 4, .bw = 1, .bh = 1};
    if (t.d.format >= 0x41 && below(3)) f.bw = f.bh = 4;
    int cpu = below(5) == 0, mark = below(2);
#ifdef NEW
    PnTexFirst r = first_mode(&t, &f, cpu, mark);
    put(r.content); put(r.follows); put(r.follows_first); put(r.by_key); put(r.follows_first && r.empty);
#else
    int mode = first_mode(&t, &f, cpu, mark);
    put(mode); put(g_tf_rule); put(g_tf_first); put(g_tf_rkey); put(g_tf_first && g_tf_empty);
#endif
    for (int i = 0; i < PN_TF_N; i++) put64(g_tf_n[i]);
}
// Formats learned for a format and a size, in more sizes than the table has room for, and what an image takes of them
static void learned(void) {
    static const int fmts[] = {37, 43, 44, 98, 99, 100, 64, 122, 77, 83, 91, 97, 95, 103, 109, 9, 10, 126, 133, 0};
    int a = fmts[below(3) ? below(3) : below(20)], b = fmts[below(20)], any = below(2), run = below(4) == 0;
    uint32_t w = below(4) ? 64 + 16 * below(9) : below(3) ? 1 + below(900) : 0, h = w ? w / 2 + 1 : 0;
#ifdef NEW
    uint32_t x[PN_TEX_VL_PER_IMAGE];
    if (below(3)) put(pn_vkb_tex_learn_view(a, b, w, h, run));
    else if (below(2)) put(pn_vkb_tex_takes_view(a, b, w, h, any));
    else for (uint32_t k = 0, n = pn_vkb_tex_view_formats(a, w, h, any, x); k < n; k++) put(x[k]);
#else
    VkFormat x[VL_PER_IMAGE];
    pthread_mutex_lock(&g_vlmu);
    if (below(3)) t_vl_run = run, put(vl_learn(a, b, w, h));
    else if (below(2)) {
        int ok = vl_pair_ok(a, b);
        if (ok) { int n = vl_formats(a, w, h, any, x, VL_PER_IMAGE); ok = 0; for (int k = 0; k < n; k++) ok |= x[k] == b; }
        put(ok);
    } else for (int k = 0, n = vl_formats(a, w, h, any, x, VL_PER_IMAGE); k < n; k++) put((uint32_t)x[k]);
    pthread_mutex_unlock(&g_vlmu);
#endif
}
// The folder of an earlier run: one with a file some lines of are no pairs, an empty one, one where the file cannot be written, none
static const char *run_folder(void) {
    static char dir[] = "/tmp/c_texture_XXXXXX";
    if (!mkdtemp(dir) || chdir(dir)) abort();
    if (device_features < 3) setenv("DM_TEMP", ".", 1); else unsetenv("DM_TEMP");
    if (device_features == 2) mkdir("vk_view_formats.txt", 0700);
    if (device_features) return dir;
    FILE *f = fopen("vk_view_formats.txt", "w");
    fputs("37 98 64 33\n37 109 64 33\n37 98 64 33\n43 64 0 0\nnot a pair\n37 0 1 1\n98 100 0 5\n", f);
    fclose(f);
    return dir;
}
static void run_folder_left(const char *dir) {   // what the next run would read
    uint64_t calls = sum;
    int c = 0, n = 0;
    FILE *f = fopen("vk_view_formats.txt", "r");
    sum = 1;
    while (f && (c = fgetc(f)) != EOF) put((uint32_t)c), n += c == '\n';
    if (f) fclose(f);
    printf("%d pairs kept %016llx\n", n, (unsigned long long)sum);
    sum = calls;
    remove("vk_view_formats.txt");
    if (system("rm -f nan-*.blk")) abort();
    if (chdir("/") || rmdir(dir)) printf("left something in the folder\n");
}
static uint64_t kinds[7];
static vka_img *made_here[48];
// Images made and given back: 48 live ones over 40 places in memory, in pools of every kind
// One of them gets another VkImage: memory of its own, all its levels, another first level, no ASTC blocks, another view format, another scale
static uint64_t swap_kinds[6];
static view_ent *one_view(VkImageView v) {
    view_ent *e = calloc(1, sizeof *e);
    e->v = v;
    return e;
}
static void swap_image(void) {
    vka_img *im = made_here[below(48)];
    if (!im || im->is_video || im->d.target == 10) return;
    static uintptr_t viewed = 0x7770000;
    im->inited = below(5) != 0, im->gpu_owned = below(2), im->track = below(2), im->holds = below(3) ? 0 : 1 + (int)below(2), im->views = one_view((VkImageView)++viewed);
    asked.live = below(8) != 0, asked.sparse = im->vpool != NULL, asked.video = 0;
    if (im->vpool) asked.live = 1;
    pass_open = below(4) == 0;
    address_space = below(3) ? 1ull << 40 : (uint64_t)below(1 << 25) << 1;
    VkCommandBuffer cb = (VkCommandBuffer)(uintptr_t)(below(20) ? 0x40 + below(3) : 0);
    if (batches_sent % 3 == 0) batches_sent++;   // (vka_rp_cb)
    if (!open_batch) open_batch = 0x500;
    static const char *const whys[] = {"a copy", "a shader", NULL};
    int which, r = 0, exact = 1;
    uint64_t gen = atomic_load(&g_tgen);
    if (im->m.z) which = 0, exact = 0, r = img_own(im, cb);
    else if (im->astc_transcode) {
        if (!im->mem) return;   // (one has storage, by which it is known not to be encoded again)
        which = 3;
        VkImage oi = 0; VkFormat ovk = 0; VkImageUsageFlags ou = 0; int oin = 0, again = cb && below(2);
        r = astc_demote_locked(im, cb, whys[below(3)], again, below(3) ? 0 : NVN_TEXTURE_FLAGS_IMAGE, below(2), &oi, &ovk, &ou, &oin);
        put64((uintptr_t)oi); put(ovk); put(ou); put((uint32_t)oin);
        if (r) astc_demote_fill_locked(im, cb, whys[below(3)], oi, ovk, ou, oin);
        put(im->cap_gen);
    } else if (im->vpool && cb && !im->rsc) {
        which = 1, im->holds = 0, exact = 2;
        r = img_rebase(im, below(im->base + im->levels), cb);
    } else if (im->base && !im->vpool && !im->rsc && im->f.bw > 1) {   // (the only soft ones)
        which = 2, im->soft = 1, im->soft_saved = 5000, g_soft_n++, g_soft_bytes += 5000;
        r = soft_harden(im, cb, "a view of level 0");
        im->soft = 0;
    } else if (im->d.target == 1 && im->levels == 1 && !im->base && im->samples == 1 && !im->rs && below(2)) {
        if (im->rsc && im->f.bw == 1 && vka_bcn_is_nvn(im->d.format)) return;   // (encoded as ASTC at 1x, it kept the format of the image it left)
        which = 5, g_img_lim = below(4) ? 0 : 1 << 20, vka_rs_q = 2 + below(7);
        r = rs_set_locked(im, cb, !im->rsc, (int)below(RS_WHY_N), (int)below(2));
    } else if (cb && !im->rs && !im->rsc) {
        which = 4, exact = 2;
        tex_t t = {.serial = im->serial, .mem = (uint8_t *)im->mem, .d = im->d, .L = im->L};
        t.d.flags |= NVN_TEXTURE_FLAGS_IMAGE;
        vka_img *n = img_create_no_astc(&t, &im->f, im->base);
        if (n) r = img_swap_in(im, n, cb);
    } else return;
    swap_kinds[which]++;
    put(which); put((uint32_t)r); put(notes); put64(atomic_load(&g_tgen) - gen); put64(g_img_bytes); put64(g_soft_n); put64(g_soft_bytes); put64(address_space);
    put64((uintptr_t)im->img); put64((uintptr_t)im->m.dm); put64(im->m.size); put(im->m.z); put(im->m.fam); put64(im->views ? (uintptr_t)((view_ent *)im->views)->v : 0); put(im->usage); put64(im->bytes);
    put(im->w); put(im->h); put(im->levels); put(im->base); put(im->f.vk); put(im->f.view); put(im->f.bw); put(im->astc_transcode); put(im->fl.nx); put(im->fl.alt);
    if (exact) { put(im->cflags); put(im->nvf); for (uint32_t i = 0; i < im->nvf; i++) put(im->vf[i]); }   // (an image that left its zeroed memory kept those of the one it left)
    if (exact == 1) put(im->pool_fit);   // (and one with another first level or other formats what was measured of the one before)
    put64((uintptr_t)im->rs); put64(im->va); put(im->rs_tw); put(im->rs_th); put(im->bfloor); put64(im->bneed); put(im->dcap); put(im->rsc); put(im->rs_no);
    put(im->inited); put(im->soft); put(im->refs); put(im->zold != NULL);
    if (exact != 1) im->cflags = im->nvf = im->pool_fit = 0;
    if (im->zold && below(2)) { vka_after(1, img_destroy, im->zold); im->zold = NULL; }
}
#ifdef NEW
// What the C before did otherwise, so that no sum has it: another first level while somebody holds the image, which went under its holder, and an encoded image with neither storage
// nor a pool, which was encoded again. With DM_VK_MEM_SHADOW on, which has to agree
static void new_image(void);
// The CPU's write-back of levels (pn_vkb_tiled_wb_by_cpu): their texels get into the storage after the wait and while no pool can go, or not at all
static void cpu_write_back(void) {
    enum { W = 64, H = 40, LEVELS = 3 };
    static pool_t pool;
    tex_t t = {.serial = 5, .pool = &pool, .d = {.target = 1, .format = 0x25, .width = W, .height = H, .depth = 1, .levels = LEVELS}};
    nvn_tex_layout(&t.d, 0, &t.L);
    uint8_t *mem = malloc(t.L.size), *clean = malloc(t.L.size), *wanted = malloc(t.L.size);
    memset(clean, 0xA5, t.L.size);
    image = (vka_img){.img = (VkImage)0x7001, .d = t.d, .L = t.L, .mem = mem, .serial = 5, .samples = 1, .levels = LEVELS, .layers = 1, .aspect = VK_IMAGE_ASPECT_COLOR_BIT, .w = W, .h = H, .pool = &pool, .pgen = 1, .track = 1};
    image.f.vk = 37, image.f.bpb = 4, image.f.bw = 1, image.f.bh = 1;
    asked.live = 1;
    for (int k = 0; k < 4; k++) {   // it goes well; the pool is gone after the wait; the wait does not end; no such level
        memcpy(mem, clean, t.L.size), memcpy(wanted, clean, t.L.size), memset(steps, 0, sizeof steps);
        scratch_at = 0, asked.live = k != 1, flush_ends = k != 2;
        uint32_t done = pn_vkb_tiled_wb_by_cpu((VkCommandBuffer)0x40, &image, k == 3 ? 1u << LEVELS : 5);
        if (!k) for (unsigned level = 0; level < LEVELS; level += 2) {
            PnTiledLevel l = nvn_tiled_level(&t.d, &t.L, level, 0);
            uint32_t from = level ? W * H * 4 : 0;
            for (uint32_t y = 0; y < l.rows; y++) for (uint32_t x = 0; x < l.row_bytes; x++) wanted[l.base + nvn_bl_offset(&l, x, y, 0)] = (uint8_t)((from + y * l.row_bytes + x) * 7 % 251);
        }
        static const char *const STEPS[] = {"w(ss)", "w()", "w", ""};
        if (done != (k ? 0 : 5) || strcmp(steps, STEPS[k]) || memcmp(mem, wanted, t.L.size)) { fprintf(stderr, "the CPU's write-back, case %d: levels %#x, steps %s, storage %s\n", k, done, steps, memcmp(mem, wanted, t.L.size) ? "wrong" : "right"); exit(1); }
    }
    free(mem), free(clean), free(wanted);
}
static uint8_t *uploaded(const nvn_texdesc *d, const uint8_t *mem, vka_fmt f) {   // what of a linear texture goes into its image
    tex_t t = {.serial = 1, .d = *d, .mem = (uint8_t *)mem};
    pn_tex_layout(&t.d, false, &t.L);
    vka_img im = {.serial = 1, .d = *d, .L = t.L, .f = f, .img = (VkImage)0x3000, .w = d->width, .h = d->height, .depth = d->depth, .layers = 1, .levels = 1, .samples = 1, .aspect = VK_IMAGE_ASPECT_COLOR_BIT};
    nan_on = 0, scratch_at = 0;
    memset(scratch, 0xaa, 1 << 16);   // (an earlier upload's bytes)
    uint64_t n = pn_vkb_tex_upload(&im, &t, (VkCommandBuffer)0x40);
    if (n != (uint64_t)((im.w + f.bw - 1) / f.bw) * ((im.h + f.bh - 1) / f.bh) * im.depth * f.bpb) abort();
    uint8_t *got = malloc(n);
    memcpy(got, scratch, n);
    return got;
}
// Linear BCn blocks decoded on the CPU, whose rows the layout pads: with the layout's stride given by the game or not
static void padded_blocks(void) {
    enum { W = 20, H = 16, ROW = 64 };
    uint8_t mem[ROW * H];
    for (size_t i = 0; i < sizeof mem; i++) mem[i] = (uint8_t)mix(i);
    nvn_texdesc d = {.target = NVN_TEXTURE_TARGET_2D, .format = NVN_FORMAT_RGBA_DXT1, .flags = NVN_TEXTURE_FLAGS_LINEAR, .width = W, .height = H, .depth = 1, .levels = 1}, given = d;
    given.stride = ROW;
    vka_fmt f = {.vk = VK_FORMAT_R8G8B8A8_UNORM, .view = VK_FORMAT_R8G8B8A8_UNORM, .bpb = 4, .bw = 1, .bh = 1};
    uint8_t *a = uploaded(&d, mem, f), *b = uploaded(&given, mem, f);
    if (memcmp(a, b, W * H * 4)) { fprintf(stderr, "linear blocks without a stride are decoded from other rows than with the layout's\n"); abort(); }
    free(a), free(b);
}
// A linear volume: its layout has room for the first slice alone, the others are zeros and not what an earlier upload left
static void volume_slices(void) {
    enum { W = 16, H = 8, D = 3 };
    uint8_t mem[W * H * 4];
    memset(mem, 0x33, sizeof mem);
    nvn_texdesc d = {.target = NVN_TEXTURE_TARGET_3D, .format = NVN_FORMAT_RGBA8, .flags = NVN_TEXTURE_FLAGS_LINEAR, .width = W, .height = H, .depth = D, .levels = 1};
    vka_fmt f = {.vk = VK_FORMAT_R8G8B8A8_UNORM, .view = VK_FORMAT_R8G8B8A8_UNORM, .bpb = 4, .bw = 1, .bh = 1};
    uint8_t *got = uploaded(&d, mem, f);
    for (size_t i = 0; i < W * H * 4 * D; i++) if (got[i] != (i < sizeof mem ? 0x33 : 0)) { fprintf(stderr, "byte %zu of a linear volume is %#x\n", i, got[i]); abort(); }
    free(got);
    d.format = NVN_FORMAT_RGBA_DXT1;   // decoded on the CPU: blocks of zeros, which are black
    got = uploaded(&d, mem, f);
    for (size_t i = W * H * 4; i < W * H * 4 * D; i++) if (got[i] != (i % 4 == 3 ? 255 : 0)) { fprintf(stderr, "byte %zu of a decoded linear volume is %#x\n", i, got[i]); abort(); }
    free(got);
    d.format = NVN_FORMAT_RGBA_ASTC_4x4;   // a block of zero bytes is the error colour
    got = uploaded(&d, mem, (vka_fmt){.vk = VK_FORMAT_ASTC_4x4_UNORM_BLOCK, .view = VK_FORMAT_ASTC_4x4_UNORM_BLOCK, .bpb = 16, .bw = 4, .bh = 4});
    uint8_t zeros[16] = {0};
    for (size_t i = W * H; i < W * H * D; i += 16) if (!memcmp(got + i, zeros, 16) || memcmp(got + i, got + W * H, 16)) { fprintf(stderr, "block %zu of a linear ASTC volume is not black\n", i / 16); abort(); }
    free(got);
}
// NaN texels of a float texture's storage go in as 0 (DM_VK_UPLOAD_FINITE), from linear rows, piece by piece and through the helper threads; off, and in other formats, as stored
static void finite_texels(void) {
    enum { W = 64, H = 64 };
    static uint8_t mem[W * H * 16];
    memset(mem, 0xff, sizeof mem);
    int finite = atomic_load(&live.upload_finite), threads = atomic_load(&live.upload_mt), least = atomic_load(&live.upload_mt_min);
    atomic_store(&live.upload_mt_min, 1);
    vka_fmt f = {.vk = VK_FORMAT_B10G11R11_UFLOAT_PACK32, .view = VK_FORMAT_B10G11R11_UFLOAT_PACK32, .bpb = 4, .bw = 1, .bh = 1};
    for (int way = 0; way < 3; way++) for (int on = 0; on < 2; on++) for (int is_float = 0; is_float < 2; is_float++) {
        nvn_texdesc d = {.target = NVN_TEXTURE_TARGET_2D, .format = is_float ? NVN_FORMAT_R11G11B10F : NVN_FORMAT_RGBA8, .flags = way ? 0 : NVN_TEXTURE_FLAGS_LINEAR, .width = W, .height = H, .depth = 1, .levels = 1};
        atomic_store(&live.upload_finite, on), atomic_store(&live.upload_mt, way == 2 ? 3 : 0);
        uint8_t *got = uploaded(&d, mem, f), want = on && is_float ? 0 : 0xff;
        for (size_t i = 0; i < W * H * 4; i++) if (got[i] != want) { fprintf(stderr, "NaN texels, way %d, on %d, float %d: byte %zu is %#x\n", way, on, is_float, i, got[i]); abort(); }
        free(got);
    }
    atomic_store(&live.upload_finite, finite), atomic_store(&live.upload_mt, threads), atomic_store(&live.upload_mt_min, least);
}
static void since_the_sums(void) {
    cpu_write_back();
    finite_texels();
    VkCommandBuffer cb = (VkCommandBuffer)0x40;
    padded_blocks();
    volume_slices();
    uint32_t held = 0, bare = 0;
    atomic_store(&live.mem_shadow, 1), atomic_store(&live.view_learn, 0);   // (what is learned goes into the run's file)
    uint64_t differences = pn_mem_sh_stats(NULL);
    for (int i = 0; i < 100000 && (held < 50 || bare < 5); i++) {
        pn_tex_astc_bl_reset();
        new_image();
        asked.live = asked.sparse = 1, asked.video = 0, address_space = 1ull << 40, pool_done = retire_fence > pool_fence ? retire_fence : pool_fence;
        run_pending();
        vka_img *im = made_here[below(48)];
        if (!im || im->is_video || im->zold || im->d.target == 10) continue;
        if (im->astc_transcode && !im->mem) {
            if (!astc_demote_locked(im, cb, "nothing to know it by", 1, 0, 0, NULL, NULL, NULL, NULL)) continue;
            if (im->astc_transcode) abort();
            bare++;
        } else if (im->vpool && !im->rsc && !im->astc_transcode && !im->m.z) {
            static uintptr_t viewed = 0x6660000;
            VkImage was = im->img;
            im->holds = 1, im->views = one_view((VkImageView)++viewed);
            pn_mem_sh_view(viewed, (uintptr_t)im);
            int made = img_rebase(im, below(im->base + im->levels), cb);
            uint64_t destroyed = count[4];
            run_pending();
            if (made ? !im->zold || im->zold->img != was || im->img == was : im->zold || im->img != was) abort();
            if (count[4] != destroyed) abort();
            pn_vkb_tex_unhold(im);
            run_pending();
            if (im->zold || count[4] != destroyed + (uint64_t)made) abort();
            held += (uint32_t)made;
        }
    }
    if (held < 50 || bare < 5 || pn_mem_sh_stats(NULL) != differences) { fprintf(stderr, "%u held, %u without storage, %llu differences\n", held, bare, (unsigned long long)(pn_mem_sh_stats(NULL) - differences)); abort(); }
}
#endif
static void gone_image(vka_img *im) {
    pn_tex_live_del(&g_lv, im);
    if (im->zold) img_destroy(im->zold);
    address_space += im->va, g_img_bytes -= im->bytes;
    free(im);
}
static void new_image(void) {
    static uint64_t serials;
    static const int targets[] = {1, 1, 1, 1, 1, 4, 4, 0, 3, 2, 8, 8, 9, 10, 10}, plain[] = {0x25, 0x38, 0x3F, 0x40, 0x0B, 0x0A, 0x29, 0x2E, 0x3D, 0x3E, 0x34, 0x35, 0x31, 0x6D};
    static const uint32_t sides[] = {1, 6, 16, 64, 100, 256, 1000, 1024, 1920, 2048, 4096, 8192},
                          flags[] = {0, 0, 0, NVN_TEXTURE_FLAGS_IMAGE, NVN_TEXTURE_FLAGS_COMPRESSIBLE, NVN_TEXTURE_FLAGS_COMPRESSIBLE | NVN_TEXTURE_FLAGS_IMAGE, NVN_TEXTURE_FLAGS_LINEAR,
                                     NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET, NVN_TEXTURE_FLAGS_DISPLAY};
    tex_t t = {.serial = ++serials};
    t.d.target = targets[below(15)];
    t.d.format = below(3) ? plain[below(14)] : below(4) ? 0x41 + (int)below(16) : 0x79 + (int)below(28);
    t.d.width = sides[below(12)], t.d.height = below(2) ? t.d.width : sides[below(12)];
    if (t.d.target == 10) t.d.width = below(8) ? 1 + below(300000) : below(2) * 270000000, t.d.height = 1;
    t.d.depth = t.d.target == 4 ? 1 + below(8) : t.d.target == 3 ? 1 + below(8) : t.d.target == 9 ? 6 * (1 + below(3)) : t.d.target == 2 ? 1 + below(64) : below(2);
    if (t.d.target == 3) t.d.height = t.d.depth;
    for (uint32_t s = t.d.width | t.d.height; s; s >>= 1) t.d.levels++;
    t.d.levels = t.d.target == 10 ? 1 : below(3) ? 1 + below(t.d.levels) : below(3);
    if (below(12) == 0 && t.d.target == 1) t.d.samples = 4, t.d.levels = 1;
    t.d.flags = (int)flags[below(9)];
    uint32_t kind = below(4);   // no pool, a plain one, a sparse one
    int in_sparse = kind == 1 || kind == 3;
    asked.live = below(16) != 0 || in_sparse, asked.sparse = in_sparse, asked.video = below(40) == 0 ? 1 + (int)below(2) : 0, asked.stride = below(2) * 512;
    asked.pool_flags = below(4) ? 0x22 : 0x21;
    int place_of = in_sparse ? 3 : (int)below(3);
    t.pool = kind ? POOL(place_of) : NULL;
    if (in_sparse && below(3)) t.d.flags |= NVN_TEXTURE_FLAGS_SPARSE;
    if (below(3) == 0 && t.pool) {   // a target of a size that changes
        t.d = (nvn_texdesc){.target = 1, .format = plain[below(3)], .flags = PN_MEM_IF_NVN_FLAGS, .width = 640 + 64 * below(4), .height = 360 + 36 * below(4), .levels = 1, .depth = 1};
        asked.pool_flags = 0x24 | PN_MEM_IF_NVN_POOL_CPU_NO_ACCESS;
    }
    uint32_t order = below(4) == 0;
#ifdef NEW
    nvn_tex_layout(&t.d, order, &t.L);
#else
    nvn_gob_switch2 = (int)order;
    nvn_tex_layout(&t.d, &t.L);
#endif
    t.off = (int64_t)below(20) << 20;
    t.mem = below(16) ? (uint8_t *)(uintptr_t)(0x7000000000 + ((uint64_t)(kind ? place_of : 4) << 32) + (uint64_t)t.off) : NULL;
    page_seed = rnd();
    vka_fmt f;
    if (!vka_fmt_of(t.d.format, &f)) return;
    if (!g_ifam) g_ifam = pn_mem_if_census_new();
    if (ifam_on() && ifam_shape(&t)) {
        PnMemIfDesc dd = {t.serial, (uintptr_t)t.pool, t.off, t.d.format, t.d.width, t.d.height};
        pn_mem_if_add(g_ifam, &dd);
        if (t.serial > 60) pn_mem_if_del(g_ifam, t.serial - 60);
    }
    for (int i = 0; i < g_nlive; i++) if (g_live[i]->mem == t.mem) {
        int learn = below(2);
        t_vl_run = below(4) == 0;
        put(same_shape(g_live[i], &t, &f, learn));
    }
    t_vl_run = 0;
    uint32_t whole = 9, level = 0;
    if (t.pool && t.mem) {
        level = sparse_base(t.pool, t.mem, &t.d, &t.L, &whole);
        put(level); put(whole);
        uint32_t lv = below(t.d.levels ? t.d.levels : 1), ly = below(3);
        uint64_t at, n;
#ifdef NEW
        at = pn_tex_level_range(&t.d, &t.L, lv, ly, &n);
        put(pn_tex_dense_floor(&t.d, &t.L, level, TEX_LIVE_F32(sparse_dense_mb_bits, 128)));
#else
        sub_range(&t.d, &t.L, lv, ly, &at, &n);
        put(dense_floor(&t.d, &t.L, level));
#endif
        put64(at); put64(n);
    }
    put(sparse_sampled(&t, &f)); put(sparse_gpu(&t, &f));
    if (!sparse_sampled(&t, &f)) level = below(6) || t.d.levels < 2 ? 0 : 1;
    address_space = below(3) ? 1ull << 40 : (uint64_t)below(1 << 25) << 1;
    g_zwant = below(3) == 0 && !(t.d.flags & NVN_TEXTURE_FLAGS_IMAGE);
    g_rswant = below(20) == 0 && t.d.target == 1, vka_rs_q = 2 + below(7);
    astc_on = below(8) != 0;
    if (below(60) == 0) pn_tex_astc_bl_add(t.pool ? (uintptr_t)t.pool ^ below(2) : (uintptr_t)t.mem);
    if (below(200) == 0) pn_tex_astc_bl_reset();
    vka_img *im = below(5) ? img_create(&t, &f, level) : img_create_no_astc(&t, &f, level);
    g_rswant = g_zwant = 0, astc_on = 1;
    put(im != NULL); put64(address_space); put64(g_img_bytes); put64(g_img_made_n); put64(g_img_made_b);
    if (!im) { count[9]++; return; }
    put64(im->serial); put64((uintptr_t)im->mem); put(im->d.flags); put(im->d.stride); put(im->d.format); put64(im->L.size);
    put64((uintptr_t)im->img); put64((uintptr_t)im->m.dm); put64(im->m.size); put(im->m.z); put(im->m.fam);
    put(im->f.vk); put(im->f.view); put(im->f.kind); put(im->f.srgb); put(im->f.bpb); put(im->f.bw); put(im->f.bh);
    put(im->usage); put(im->aspect); put(im->w); put(im->h); put(im->depth); put(im->layers); put(im->levels); put(im->samples); put64(im->bytes);
    put(im->cflags); put(im->nvf);
    for (uint32_t i = 0; i < im->nvf; i++) put(im->vf[i]);
    put(im->fl.any); put(im->fl.alt); put(im->fl.nx);
    for (int i = 0; i < im->fl.nx; i++) put(im->fl.x[i]);
    put(im->refs); put(im->inited); put(im->is_video); put64(im->last_frame); put64(im->last_fence); put(im->vpool == t.pool); put(im->pool == t.pool); put64(im->pfin); put64(im->pgen);
    put(im->base); put(im->bfloor); put64(im->bneed); put(im->dcap); put64((uintptr_t)im->rs); put64(im->va); put(im->rs_tw); put(im->rs_th); put(im->rsc); put(im->astc_transcode); put(im->pool_fit);
    vka_img **place = &made_here[below(48)];
    if (*place) gone_image(*place);
    *place = im;
    pn_tex_live_add(&g_lv, im, im->mem);
    kinds[im->rs ? 0 : im->m.z ? 1 : im->m.fam ? 2 : im->astc_transcode ? 3 : im->base ? 4 : t.d.target == 10 ? 5 : 6]++;
}
// Storages and parts of them copied into images: of every kind of texture, some of the pages behind sparse ones mapped, and what the CPU writes in between
static uint64_t upload_kinds[6];
static void upload(void) {
    static const int targets[] = {1, 1, 1, 1, 4, 4, 2, 8, 0, 3, 10, 10}, plain[] = {0x25, 0x38, 0x01, 0x0D, 0x29, 0x2E, 0x3F, 0x3C, 0x34, 0x79, 0x7D, 0x86};
    static const uint32_t sides[] = {1, 3, 16, 33, 64, 100, 128, 200, 256, 300, 512, 640, 1024};
    if (!heap) {
        heap = mmap((void *)0x210000000000, HEAP, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);   // (some lines name an address in it)
        if (heap == MAP_FAILED) abort();
        scratch = calloc(1, SCRATCH);
        for (size_t i = 0; i < HEAP; i += 8) memcpy(heap + i, &(uint64_t){i / 4096 % 7 == 3 ? 0 : mix(i)}, 8);
        heap_pool = (pool_t){.mem = heap, .size = HEAP, .flags = 0x24}, paged = (pool_t){.size = VIRTUAL, .flags = 0x200};
        game_memory();
    }
    static uint64_t serials;
    tex_t t = {.serial = ++serials};
    t.d.target = targets[below(12)], t.d.format = below(2) ? plain[below(12)] : below(4) ? 0x41 + (int)below(16) : 0x79 + (int)below(28);
    t.d.width = sides[below(13)], t.d.height = below(2) ? t.d.width : sides[below(13)];
    t.d.depth = t.d.target == 4 || t.d.target == 3 ? 1 + below(5) : t.d.target == 2 ? 1 + below(20) : 1;
    if (t.d.target == 10) t.d.width = 1 + below(100000), t.d.height = 1, t.d.format = plain[below(7)];
    for (uint32_t s = t.d.width | t.d.height; s && t.d.target != 10; s >>= 1) t.d.levels++;
    t.d.levels = t.d.target == 10 ? 1 : 1 + below(t.d.levels);
    uint32_t kind = below(9);
    if (kind == 0 && t.d.target != 10) {
        t.d.flags = below(2) ? NVN_TEXTURE_FLAGS_LINEAR : NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET;
        if (below(3) || t.d.target == 2) t.d.levels = 1, t.d.target = 1, t.d.depth = 1;   // (of a linear volume the C filled only the first slice, the others held anything: volume_slices)
    }
    int in_pages = kind > 4 && t.d.target != 10;
    if (in_pages && below(3)) t.d.flags |= NVN_TEXTURE_FLAGS_SPARSE;
    if (in_pages && below(4) == 0) t.d.width = 1024 << below(2), t.d.height = 1024, t.d.levels = 1 + below(11);
    vka_fmt f;
    if (!vka_fmt_of(t.d.format, &f)) return;
    if (f.bw == 1 && (t.d.format == 0x41 || t.d.format == 0x45)) t.d.format++;   // (BC1 without an alpha was decoded with four colours always: bcn_tests.rs)
    int bw = 1, bh = 1, bpb = nvn_fmt_bpb(t.d.format, &bw, &bh);
    if (kind == 0 && below(4)) t.d.stride = (t.d.width + bw - 1) / bw * bpb + below(3) * 64 - (below(20) == 0 ? 4 : 0);
    if (kind == 0 && !t.d.stride && bw > 1 && f.bw == 1) {   // (the C took blocks to be decoded by the length of their rows, whatever the layout's stride: padded_blocks)
        uint32_t align = t.d.flags & NVN_TEXTURE_FLAGS_LINEAR ? 32 : 128;
        t.d.stride = ((t.d.width + bw - 1) / bw * bpb + align - 1) / align * align;
    }
#ifdef NEW
    nvn_tex_layout(&t.d, below(4) == 0, &t.L);
#else
    nvn_gob_switch2 = below(4) == 0;
    nvn_tex_layout(&t.d, &t.L);
#endif
    if (!t.L.size || t.L.size > 5 << 20) return;
    static vka_img im;
    im = (vka_img){0};
    im.serial = t.serial, im.d = t.d, im.L = t.L, im.f = f, im.img = (VkImage)(uintptr_t)0x3000;
    im.layers = t.d.target == 2 || t.d.target == 10 ? 1 : t.L.layers, im.depth = t.d.target == 2 ? t.d.depth : 1, im.levels = t.d.levels, im.samples = 1;
    im.aspect = f.kind == 3 ? VK_IMAGE_ASPECT_DEPTH_BIT : VK_IMAGE_ASPECT_COLOR_BIT;
    im.w = t.d.width, im.h = t.d.target == 0 || t.d.target == 3 ? 1 : t.d.height;
    if (t.d.target == 10) im.h = (im.w + 16383) / 16384, im.w = im.w < 16384 ? im.w : 16384;
    if (im.levels > 1 && t.d.target != 2 && below(4) == 0) {
        im.base = 1 + below(im.levels - 1), im.levels -= im.base;
        im.w = im.w >> im.base ? im.w >> im.base : 1, im.h = im.h >> im.base ? im.h >> im.base : 1;
    }
    if (kind == 0 && below(6) == 0) im.is_video = 1;
    if (vka_bcn_is_nvn(t.d.format) && t.d.target != 2 && !im.is_video && below(3) == 0) {
        im.astc_transcode = 1, im.f = (vka_fmt){.vk = VK_FORMAT_ASTC_4x4_UNORM_BLOCK, .view = VK_FORMAT_ASTC_4x4_UNORM_BLOCK, .bpb = 16, .bw = 4, .bh = 4};
        im.usage = below(3) ? VK_IMAGE_USAGE_STORAGE_BIT : 0;
    }
    uint64_t place = (uint64_t)below((HEAP - (uint32_t)t.L.size) >> 9) << 9;
    t.mem = in_pages ? paged.mem + ((uint64_t)below((VIRTUAL - (6 << 20)) >> 16) << 16) : heap + place;
    im.mem = t.mem;
    if (in_pages) {
        t.pool = &paged, im.vpool = &paged;
        uint64_t at = (uint64_t)(t.mem - paged.mem), pages = (t.L.size + 4095) >> 12;
        for (uint32_t i = below(6); i; i--) {
            uint64_t first = below((uint32_t)pages), n = 1 + below(below(3) ? (uint32_t)pages : 20);
            if (n > pages - first) n = pages - first;
            map_pages(at + (first << 12), below(4) ? (int64_t)below((uint32_t)((HEAP >> 12) - n + 1)) << 12 : -1, n << 12);
        }
        uint32_t tw, th, td;
        int tiled = nvn_tex_sparse_tiles(&t.d, &tw, &th, &td);
        if (tiled > (int)im.base && td == 1 && !im.astc_transcode && below(3)) im.rs = (vks_img *)(uintptr_t)(0x90000 + below(50)), im.rs_tw = tw, im.rs_th = th;
    } else im.span = span_of(t.mem, t.L.size);
    nan_on = below(12) == 0, hal.upload_mt_bcn = below(2);
    atomic_store(&live.upload_mt, (int)below(5) - (below(9) == 0)), atomic_store(&live.upload_mt_min, below(2) ? 1 : 1 << below(20)), atomic_store(&live.upload_mt_bcn, (int)below(3) - 1);
    if (im.astc_transcode) atomic_store(&live.upload_mt_bcn, 0);   // (encoded on the GPU: the old C knew no other way)
    atomic_store(&live.bands, below(9) != 0);
    atomic_store(&live.nanscan_dump_active, 1), atomic_store(&live.nanscan_dump_fmt, 0x79), atomic_store(&live.nanscan_dump_w, 64);
    uint64_t flags = atomic_load(&live.debug_flags);
    atomic_store(&live.debug_flags, flags | 1ull << 32);
    asked.overlay = 0;
    if (!open_batch) open_batch = 0x500;
    VkCommandBuffer cb = (VkCommandBuffer)(uintptr_t)(below(3) ? open_batch : 0x40);
    uploading = (const void *)&im.f.bpb;
    _Static_assert(offsetof(vka_fmt, bh) == offsetof(vka_fmt, bpb) + 2, "the blocks of a format");
    uint64_t bytes = 0, seen = now_written(), mapped = now_mapped();
    put64(demoted);
    if (in_pages && below(2)) {   // again, after changes
        uint64_t at = (uint64_t)(t.mem - paged.mem), pages = (t.L.size + 4095) >> 12;
        if (below(2)) cpu_writes(heap + ((size_t)below((HEAP >> 12) - 5) << 12), 1 + below(20000));
        if (below(2)) { uint64_t first = below((uint32_t)pages); map_pages(at + (first << 12), below(2) ? (int64_t)below(1000) << 12 : -1, 4096); }
        int all = below(4) == 0, only_bind = im.rs && below(3) == 0;
#ifdef NEW
        pn_vkb_tex_upload_mapped(&im, cb, mapped, seen, all, only_bind);
#else
        upload_sparse_parts(&im, cb, mapped, seen, all, only_bind);
#endif
        upload_kinds[0]++;
    } else if (!in_pages && below(3) == 0) {   // a part the CPU wrote
        size_t lo = below((uint32_t)t.L.size), hi = lo + 1 + below(below(2) ? 5000 : (uint32_t)(t.L.size - lo));
        if (hi > t.L.size) hi = t.L.size;
        cpu_writes(t.mem + lo, hi - lo);
        int rows = upload_rows_tracked(&im, &t, cb, lo, hi, below(2));
        // The reference reports whether rows were attempted and whether bands finished.
        // Preserve those answers for trace parity, including injected scratch failures.
        put(rows != 0);
        if (!rows) {
            if (below(2)) im.L.size = t.L.size < 1 << 20 ? 1 << 20 : t.L.size;   // (large ones only: these count as such)
            int bands = upload_bands_tracked(&im, &t, cb, lo, hi, seen);
            bands = bands > 0;
            put((uint32_t)bands);
            upload_kinds[1 + bands]++;
        } else upload_kinds[3]++;
    } else if (t.d.target == 10 && below(2)) {
        uint32_t r0 = below(im.h), r1 = r0 + 1 + below(im.h);
        size_t at = (size_t)r0 * im.w * im.f.bpb, len = t.L.size > at ? t.L.size - at : 0;
#ifdef NEW
        put(pn_vkb_tex_upload_elements(&im, cb, t.mem + at, len, r0, r1, &bytes));
#else
        put((uint32_t)tbuf_rows_from(&im, cb, t.mem + at, len, r0, r1, &bytes));
#endif
        upload_kinds[4]++;
    } else {
        upload_(&im, &t, cb, &bytes);
        upload_kinds[5]++;
    }
    uploading = NULL;
    put64(bytes); put64(g_rows_up); put64(atomic_load(&g_up_bytes)); put64((uint64_t)demoted);
    atomic_store(&live.debug_flags, flags);
}
static void passes(void) {
    VkCommandBuffer cb = (VkCommandBuffer)0x40;
    if (below(3)) {   // BCn into ASTC
        static const int fmts[] = {0x41, 0x42, 0x44, 0x46, 0x48, 0x49, 0x4B, 0x4D, 0x4E, 0x4A, 0x50, 0x25};
        int f = fmts[below(12)], image_of = below(2), barrier = below(2);
        uint32_t w = below(20) ? 1 + below(300) : 0, h = below(20) ? 1 + below(300) : 0, bx = (w + 3) / 4, by = (h + 3) / 4, row = bx + (below(4) ? 0 : below(9)) - (below(30) == 0);
        uint64_t from = 0x5000 + below(3), to = image_of ? 0 : 0x5100 + below(3), view = image_of ? 0x5200 + below(3) : 0, off = (uint64_t)below(9999) * 4 + (below(30) == 0), out = (uint64_t)below(999) * 16;
        uint64_t size = (uint64_t)row * by * 16 + (below(4) ? 0 : below(64)) - (below(9) ? 0 : 1 + below(500));
        if (below(40) == 0) from = 0;
        if (below(40) == 0) to = view = below(2) ? 0 : 0x5300;
#ifdef NEW
        PnVkbAstcDispatch q = {.src = from, .src_off = off, .src_size = size, .dst = to, .dst_off = out, .dst_view = view, .nvn_format = f, .width = w, .height = h, .row_blocks = row, .barrier = barrier};
        atomic_store(&live.upload_mt_bcn, 0);   // (on the GPU, as the old C)
        if (below(9) == 0) put(pn_vkb_astc_ready());
        // Subtracting more than the generated length also exercises near-UINT64_MAX
        // sizes. A finite range that wraps the buffer must fail before recording.
        if (size != VK_WHOLE_SIZE && size > UINT64_MAX - off) {
            if (pn_vkb_astc_dispatch(cb, &q)) abort();
            // Compare the same shader access with the old C using a buffer that starts
            // at the aligned binding. The old planner used WHOLE_SIZE if even the
            // range relative to that binding could not be represented.
            astc_src_origin = off / V.sb_align * V.sb_align;
            q.src_off -= astc_src_origin;
            if (size > UINT64_MAX - q.src_off) q.src_size = VK_WHOLE_SIZE;
        }
        put(pn_vkb_astc_dispatch(cb, &q));
        astc_src_origin = 0;
#else
        if (below(9) == 0) put(vka_bcn_astc_init() == 0);
        put(vka_bcn_astc_dispatch(cb, f, (VkBuffer)(uintptr_t)from, off, size, (VkBuffer)(uintptr_t)to, out, (VkImageView)(uintptr_t)view, w, h, row, 0, barrier) == 0);
#endif
        return;
    }
    static const int fmts[] = {0x25, 0x25, 0x01, 0x0D, 0x29, 0x2E, 0x42};
    static pool_t pool;
    tex_t t = {.serial = below(1000), .pool = &pool, .d = {.target = below(5) ? 1 : 4, .format = fmts[below(7)], .width = 16u << below(5), .height = 16u << below(5), .depth = 1, .levels = 1 + below(6)}};
    if (t.d.target == 4) t.d.depth = 1 + below(3);
    if (below(3) == 0) t.d.width += below(30);
    if (below(9) == 0) t.d.flags = below(2) ? NVN_TEXTURE_FLAGS_COMPRESSIBLE : NVN_TEXTURE_FLAGS_LINEAR;
    if (below(5) == 0) t.d.pkg_block_h = 1 + below(5);
    uint32_t order = below(4) == 0;
#ifdef NEW
    nvn_tex_layout(&t.d, order, &t.L);
#else
    nvn_gob_switch2 = (int)order;
    nvn_tex_layout(&t.d, &t.L);
#endif
    t.mem = (uint8_t *)(uintptr_t)(0x20000000ull + ((uint64_t)below(4096) << 14) + (below(9) ? 0 : 2 * below(9)));   // never read
    asked.live = below(20) != 0, asked.sparse = below(20) == 0, asked.pool_flags = below(9) ? 0x24 : 0x21;
    int bw = 1, bh = 1, bpb = nvn_fmt_bpb(t.d.format, &bw, &bh);
    VkImage p_img = (VkImage)(uintptr_t)(0x7000 + below(9));
    int p_samples = (int)(below(20) ? 1 : 4), p_pgen = (int)(below(15) != 0), p_track = (int)(below(9) != 0), p_tf = (int)(below(9) == 0), p_tf_key = (int)(below(3) == 0), p_astc_transcode = (int)(below(30) == 0);   // (one after another: C leaves the order of an initializer open)
    image = (vka_img){.img = p_img, .d = t.d, .L = t.L, .mem = t.mem, .serial = t.serial, .samples = p_samples, .levels = t.d.levels, .layers = t.L.layers, .aspect = VK_IMAGE_ASPECT_COLOR_BIT, .w = t.d.width, .h = t.d.height, .pool = &pool, .pgen = p_pgen, .track = p_track, .tf = p_tf, .tf_key = p_tf_key, .astc_transcode = p_astc_transcode};
    image.f.vk = 37, image.f.bpb = bpb, image.f.bw = bw, image.f.bh = bh;
    unsigned level = below(t.d.levels + (below(9) == 0)), layer = below(t.L.layers);
    uint32_t w = t.d.width >> level ? t.d.width >> level : 1, h = t.d.height >> level ? t.d.height >> level : 1;
    NVNcopyRegion r = {.width = (int)w - (below(9) == 0), .height = (int)h, .depth = 1};
    size_t row = (size_t)((w + bw - 1) / bw) * (size_t)bpb;
    if (below(3) == 0) row = (row + 255) & ~(size_t)255;
    row = (row + 3) & ~(size_t)3;
    put(vka_tex_b2t_mirror(cb, &image, &t, level, layer, &r, (VkBuffer)(uintptr_t)(below(40) ? 0x6000 + below(3) : 0), (VkDeviceSize)below(9999) * 4, row, row * ((h + bh - 1) / bh)));
}
// The pool's slots, and the IDs the GPU reads through them: a submission in ten reads some, one in three is seen done late
static void pools(void) {
    VkCommandBuffer cb = below(50) ? (VkCommandBuffer)0x40 : NULL;
    int id = 1 + (int)below(below(3) ? 40 : REGISTERED - 1);
    asked.live = below(9) != 0;
    switch (below(8)) {
    case 0:
        memset(&registered[id], 0, sizeof registered[id]);
        if (below(8)) registered[id] = (treg_ent){.t = {.serial = (uint64_t)id + 1, .pool = below(3) ? (void *)&sparse : NULL}, .img = below(8) == 0, .pgen = below(8) ? below(8) != 0 : 0};
        memset(&pool_image[id], 0, sizeof pool_image[id]);
        pool_image[id].bytes = below(3) ? 0 : 1 + below(1 << 24);
        pool_image[id].last_frame = below(2) ? frame + 5 : 0;
#ifdef NEW
        image_follows(id);
#endif
        if (atomic_load(&g_gpu_end) <= id) atomic_store(&g_gpu_end, id + 1);
        break;
    case 1:
    case 2:
        for (int n = nkept == 2 ? (int)below(9) : 0; n--;) {
            uint32_t bit = below(40) ? below(below(2) ? 64 : REGISTERED) : below(1 << 20);
            kept[0].ptr[bit / 8] |= (uint8_t)(1 << bit % 8);
        }
        if (below(5)) vka_tex_pfb_draw();
        pool_fence++;
        vka_tex_pfb_commit(cb, pool_fence);
        break;
    case 3:
        pool_done = below(12) ? pool_fence - below(3) : 0;
        frame += below(2);
#ifdef NEW
        pool_registered();
        pn_vkb_pool_reads_take(vka_done(), vka_frame(), vka_fence_last());
#else
        pfb_consume_locked();
#endif
        break;
    case 4:   // a submission's start (write_tex)
#ifdef NEW
        for (uint32_t i; pn_vkb_pool_next(&i);) {
#else
        for (int k = 0; k < g_ntd; k++) {
            int i = g_tdirty[k];
            g_tdflag[i] = 0;
#endif
            vka_img *im = &pool_image[i];
            put((uint32_t)i);
#ifdef NEW
            int want = pn_vkb_pool_reads_wanted((uint32_t)i);
#else
            int want = g_pfb_st && (g_pfb_st[i] & PFB_WANT);
            if (want) g_pfb_st[i] &= (uint8_t)~PFB_WANT;
#endif
            put((uint32_t)want);
            if (want && below(4)) im->bytes = 1 + below(1 << 22);
            int has = im->bytes != 0, null = !has || below(9) == 0;
#ifdef NEW
            image_follows((int)i);
            pn_vkb_pool_reads_slot((uint32_t)i, null, want && has ? (int64_t)im->bytes : -1);
#else
            if (g_pfb_st) {
                if (null) g_pfb_st[i] |= PFB_NULL; else g_pfb_st[i] &= (uint8_t)~PFB_NULL;
                if (want && has) { g_pfb_made++; g_pfb_made_b += im->bytes; if (g_pfb_st[i] & PFB_MADE) g_pfb_again++; g_pfb_st[i] |= PFB_MADE; }
            }
#endif
        }
#ifndef NEW
        g_ntd = 0;
#endif
        break;
    case 5:   // evicted
        pool_image[id].bytes = 0;
#ifdef NEW
        image_follows(id);
#endif
        break;
    case 6:   // a view for a slot
    case 7: {
        int storage = below(4) == 0;
        uint64_t view = below(12) ? 0xb000 + below(3) : 0, serial = below(3);
        uint32_t slot = below(60) ? (uint32_t)id : below(1 << 20);
#ifdef NEW
        uint64_t old = 0, writes, changes;
        put(pn_vkb_pool_slot_put(storage, slot, view, serial, &old));
        vka_tex_slot_counts(&writes, &changes);
#else
        static vkps slots[3];
        const void *old = NULL;
        put((uint32_t)vkps_put(&slots[storage ? 2 : 0], slot, (const void *)(uintptr_t)view, serial, &old));
        uint64_t writes = slots[0].writes + slots[2].writes, changes = slots[0].changes + slots[2].changes;
#endif
        put64((uint64_t)old); put64(writes); put64(changes);
    }
    }
    put64(pool_image[id].last_frame); put64(pool_image[id].last_fence);
}
// What a device leaves of the tables and the bitmap
static void pool_device(uint32_t images, int uab, int fstores, int vstores, int reads) {
    p12 = (VkPhysicalDeviceVulkan12Properties){VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_PROPERTIES, .maxPerStageDescriptorUpdateAfterBindSamplers = 1 << 20,
        .maxPerStageDescriptorUpdateAfterBindStorageBuffers = 1 << 20, .maxPerStageDescriptorUpdateAfterBindSampledImages = images, .maxPerStageDescriptorUpdateAfterBindStorageImages = 1 << 20,
        .maxDescriptorSetUpdateAfterBindSamplers = 1 << 20, .maxDescriptorSetUpdateAfterBindStorageBuffers = 1 << 20, .maxDescriptorSetUpdateAfterBindSampledImages = 1 << 21,
        .maxDescriptorSetUpdateAfterBindStorageImages = 1 << 20};
    V.uab = uab, V.fstores = fstores, V.vstores = vstores, V.props.limits.maxBoundDescriptorSets = 8, asked.tex.pool_fb = reads, asked.tex.samp_slots = 32768;
}
static void pool_made(void) {
    for (int k = 0; k < 2; k++) {
        if (below(2)) put(vka_tex_pfb_flags());
        vka_tex_bindless_ready();
        put(vka_tex_pfb_flags());
        put64((uintptr_t)vka_bindless_set()); put64((uintptr_t)vka_bindless_layout()); put(vka_bindless_tex_slots());
        put64((uintptr_t)vka_pfb_set()); put64((uintptr_t)vka_pfb_layout());
    }
    for (int k = 0; k < nkept && nkept == 2; k++) for (int i = 0; i < 1 << (k ? 20 : 17); i += 4093) put(kept[k].ptr[i]);
}
// Both are made once in a process: one for each device they can meet
static void pool_devices(void) {
    uint64_t *said_by = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    for (int i = 0; i < 500; i++) {
        fflush(stdout);
        pid_t child = fork();
        int status;
        if (child) {
            if (waitpid(child, &status, 0) != child || status) abort();
            put64(said_by[0]); put64(said_by[1]);
            continue;
        }
        seed = 0x9e3779b97f4a7c15 * (uint64_t)(i + 1);
        static const uint32_t limits[] = {0, 1, 64, 65, 320, 640, 641, 1024, 4096, 1 << 16, 1 << 20, 1 << 23, UINT32_MAX};
        pool_device(1 << 20, below(6) != 0, below(6) != 0, below(2), below(6) != 0);
        for (uint32_t *l = &p12.maxPerStageDescriptorUpdateAfterBindSamplers; l <= &p12.maxDescriptorSetUpdateAfterBindInputAttachments; l++) *l = limits[below(3) ? 8 + below(5) : below(13)];
        if (below(5) == 0) V.props.limits.maxBoundDescriptorSets = 1 + below(4);
        if (below(3) == 0) asked.tex.samp_slots = 1 + below(40000);
        if (below(3) == 0) fail_every = 1 + below(7);
        if (below(6) == 0) kept_fails = 1 + below(2);
        V.sb_align = 16u << below(6);
        vka_tex_init();
        pool_made();
        said_by[0] = sum, said_by[1] = said;
        _exit(0);
    }
    printf("500 devices' pool tables %016llx\n", (unsigned long long)sum);
    sum = 0;
}
static void device(int round) {
    VkPhysicalDeviceLimits *l = &V.props.limits;
    l->maxSamplerAllocationCount = round % 5 == 4 ? 40 : 100000;
    l->maxSamplerAnisotropy = round % 3 ? 16 : 1;
    l->maxSamplerLodBias = round % 2 ? 15 : 4;
    l->maxImageDimension1D = round % 4 ? 16384 : 4096;
    l->maxImageDimension2D = round % 7 == 6 ? 8192 : 16384;
    l->maxTexelBufferElements = round % 3 == 2 ? 65536 : 1u << 28;
    l->minTexelBufferOffsetAlignment = round % 4 == 3 ? 64 : round % 4 == 2 ? 0 : 1;
    V.minmax = round % 3 != 1;
    V.push_desc = device_features & 1, V.astc_4x4 = 1, V.astc_block_texel = device_features >> 1 & 1, V.sb_align = 64;
    l->minStorageBufferOffsetAlignment = 64, l->maxStorageBufferRange = 1u << 27, l->maxComputeWorkGroupCount[0] = 65535;
    atomic_store(&live.b2t_mirror, 1);
    bcn_quirk = round / 4 * 37 & 1023;
    fail_every = round % 4 == 1 ? 9 : round % 4 == 2 ? 200 : 0;
    memory_seed = (uint64_t)round / 3 * 0x1234567;
    atomic_store(&live.tex_memo, round % 6 != 5);
    atomic_store(&live.ubwc, round % 5 != 3);
    atomic_store(&live.view_learn, round / 8 % 5 != 3);
    atomic_store(&live.tbuf_mode, round % 11 == 10 ? 0 : round % 11 == 9 ? 2 : 1);
    atomic_store(&live.samp_log, round % 2);
    atomic_store(&live.debug_flags, round % 4 < 2 ? 1ull << 24 : 0);
    V.comp_ctl = round % 6 != 3, V.guest_type = round % 5 == 4 ? UINT32_MAX : (uint32_t)round % 3;
    asked.dev.ubwc_rawview = round % 5 != 2, asked.tex.img_family = round % 7 != 5;
    no_aliasing = round % 9 == 8, defaults.zshare_big_color = round % 3 == 0;
    static const float edges[] = {0, 1, 32, 128, 64, -1};
    atomic_store(&live.zshare, round % 8 != 7);
    atomic_store(&live.zshare_max_mb_bits, ((union { float f; uint32_t w; }){edges[5 - round % 3]}).w);
    atomic_store(&live.sparse_res_mb_bits, ((union { float f; uint32_t w; }){edges[round / 3 % 3]}).w);
    atomic_store(&live.sparse_dense_mb_bits, ((union { float f; uint32_t w; }){edges[round / 2 % 5]}).w);
    atomic_store(&live.bigimg_mb_bits, ((union { float f; uint32_t w; }){edges[round / 4 % 5]}).w);
    residency = round % 10 != 9;
    vka_tex_init();
}
static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (double)t.tv_sec * 1e9 + (double)t.tv_nsec;
}
#ifdef NEW
#define CALL(f) f
#else   // from another file, as the draws call them
#define CALL(f) ({ static __typeof__(&f) volatile f_ = f; f_; })
#endif
#define TIME(what, n, ...) do { \
        double best = 1e18; \
        for (int r = 0; r < 7; r++) { double t0 = now(); for (int i = 0; i < (n); i++) { __VA_ARGS__; } double t = (now() - t0) / (n); if (t < best) best = t; } \
        printf("%-28s %6.2f ns\n", what, best); } while (0)
static void *sleeper(void *arg) { for (;;) pause(); }
static void times(void) {
    static volatile uint64_t keep;
    pthread_t other;   // glibc's mutexes do without atomics in a process of one thread
    pthread_create(&other, NULL, sleeper, NULL);
    device(0);
    uint64_t at = 0x10000000;
    for (int i = 1; i < TEXTURES; i++, at += 1 << 16) {   // all of it placed
        for (VkBuffer b; vka_gpu_addr_run(at, 4000, &b, &(VkDeviceSize){0}) < 4000;) at += 1 << 16;
        textures[i].addr = at, textures[i].elems = 1000, textures[i].format = 0x25;
#ifdef NEW
        buffer_registered(i);
#endif
    }
    for (int id = 1; id < 300; id++) { samp_par p = sampler(); gpb_reg_samp(id, &p); }
    TIME("sampler of a view", 5000000, keep += (uintptr_t)CALL(vka_samp_id_rec)(1 + i % 64, VK_FORMAT_R8G8B8A8_UNORM));
    TIME("default sampler", 5000000, keep += (uintptr_t)CALL(vka_samp_default)());
    TIME("texel buffer view", 1000000, keep += (uintptr_t)CALL(vka_tbuf_view)(1 + i % 32, 0));
    TIME("image pending, not a buffer", 5000000, keep += CALL(vka_tbuf_pending)(0, 1));
    TIME("guest write, no images", 5000000, CALL(vka_tbuf_wrote)(0x1000, 64));
    vka_fmt f;
    TIME("format", 5000000, CALL(vka_fmt_of)(0x25, &f); keep += f.vk);
    TIME("BCn format", 5000000, CALL(vka_fmt_of)(0x42 + i % 8, &f); keep += f.vk);
    for (int i = 0; i < 40; i++) feats((VkFormat)(1 + i * 4));   // a game's
    TIME("image features", 5000000, keep += feats(VK_FORMAT_R8G8B8A8_UNORM));
    pool_device(1 << 20, 1, 1, 1, 1);
    vka_tex_init();
    vka_tex_pfb_flags(), vka_tex_bindless_ready();
    TIME("pool read by a draw", 5000000, CALL(vka_tex_pfb_draw)(); keep += (uintptr_t)CALL(vka_bindless_set)() + (uintptr_t)CALL(vka_pfb_set)());
    TIME("sampler registered", 200000, samp_par p = {.minf = (uint8_t)(i % 6)}; CALL(gpb_reg_samp)(1 + i % 256, &p));
    atomic_store(&live.upload_mt_bcn, 1), atomic_store(&live.upload_mt_min, 1 << 18);
    static vka_img im;
    for (int k = 0; k < 5; k++) {   // a texture of 1024x1024: RGBA8 whole, on one thread and with helpers; BC7 decoded so; and 20 small ones
        tex_t t = {.d = {.target = 1, .format = k == 2 || k == 3 ? 0x4d : 0x25, .width = k == 4 ? 64 : 1024, .height = k == 4 ? 64 : 1024, .depth = 1, .levels = 1}};
#ifdef NEW
        nvn_tex_layout(&t.d, 0, &t.L);
#else
        nvn_gob_switch2 = 0;
        nvn_tex_layout(&t.d, &t.L);
#endif
        if (!scratch) scratch = calloc(1, SCRATCH);
        t.mem = calloc(1, t.L.size);
        im = (vka_img){.d = t.d, .L = t.L, .mem = t.mem, .img = (VkImage)0x3000, .w = t.d.width, .h = t.d.height, .depth = 1, .levels = 1, .layers = 1, .samples = 1, .aspect = 1,
                       .f = {.vk = VK_FORMAT_R8G8B8A8_UNORM, .view = VK_FORMAT_R8G8B8A8_UNORM, .bpb = 4, .bw = 1, .bh = 1}};
        atomic_store(&live.upload_mt, k & 1 ? 3 : 0);
        static const char *const names[] = {"RGBA8 uploaded", "RGBA8 with helpers", "BC7 decoded", "BC7 with helpers", "a small one"};
        TIME(names[k], k == 4 ? 20000 : k < 2 ? 300 : 30, upload_(&im, &t, (VkCommandBuffer)0x40, &(uint64_t){0}));
        free(t.mem);
    }
}
int main(int argc, char **argv) {
    if (argc > 1) { times(); return 0; }
    pool_devices();
    for (device_features = 0; device_features < 4; device_features++) {
        fflush(stdout);
        pid_t child = fork();
        int status;
        if (child) {
            if (waitpid(child, &status, 0) != child || status) return 1;
            continue;
        }
        const char *dir = run_folder();
        if (mmap(POOL(0), 4 << 12, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0) == MAP_FAILED) abort();   // (their storage is asked for: they have none)
        pool_device(device_features == 2 ? 1500 : 1 << 21, 1, device_features != 3, device_features != 1, 1);
        for (int round = 0; round < 60; round++) if (round / 2 % 4 == (int)device_features) {
            device(round);
            if (round < 8) pool_made();
            seed = 0x9e3779b97f4a7c15 * (uint64_t)(round + 1);
            for (int i = 0; i < 6000; i++) {
                if (round % 2) samplers(); else buffers();
                if (i % 8 == 0) formats();
                if (i % 16 == 1) read_one(1);
                if (i % 2 == 0) first_use();
                if (i % 4 == 2) passes();
                if (i % 8 == 3) learned();
                if (i % 2) pools();
                if (i % 4 == 1) new_image();
                if (i % 4 == 3) upload();
                if (i % 4 == 2) swap_image();
            }
            run_pending();
            printf("%d calls %016llx lines %016llx: samplers %llu, buffer views %llu gone %llu, images %llu gone %llu, copies %llu, reads %llu of %llu from images, given back %016llx\n", round, (unsigned long long)sum, (unsigned long long)said,
                   (unsigned long long)count[0], (unsigned long long)count[1], (unsigned long long)count[2], (unsigned long long)count[3], (unsigned long long)count[4], (unsigned long long)count[5],
                   (unsigned long long)count[6], (unsigned long long)count[7], (unsigned long long)gone);
        }
        // more slices or layers than the image has or one copy takes: only what is read counts, and nothing fails (the Rust makes fewer objects on the way)
        steady = 1, fail_every = 0;
        for (int i = 0; i < 400; i++) read_one(0);
        printf("many slices %016llx\n", (unsigned long long)sum);
        gone = 0;
#ifdef NEW
        fflush(stdout);
        if (!(child = fork())) { since_the_sums(); _exit(0); }
        if (waitpid(child, &status, 0) != child || status) return 1;
        pn_vkb_astc_destroy();
#else
        vka_bcn_astc_destroy();
#endif
        printf("images: %llu sparse, %llu zeroed, %llu of a family, %llu encoded, %llu without their finest levels, %llu buffers, %llu others, %llu not made\n", (unsigned long long)kinds[0], (unsigned long long)kinds[1],
               (unsigned long long)kinds[2], (unsigned long long)kinds[3], (unsigned long long)kinds[4], (unsigned long long)kinds[5], (unsigned long long)kinds[6], (unsigned long long)count[9]);
        printf("swaps: %llu to memory of their own, %llu to another first level, %llu made whole, %llu without ASTC, %llu with other formats, %llu scaled\n", (unsigned long long)swap_kinds[0], (unsigned long long)swap_kinds[1],
               (unsigned long long)swap_kinds[2], (unsigned long long)swap_kinds[3], (unsigned long long)swap_kinds[4], (unsigned long long)swap_kinds[5]);
        printf("uploads: %llu of changed pages, %llu bands, %llu of rows, %llu of elements, %llu whole, %llu neither rows nor bands\n", (unsigned long long)upload_kinds[0], (unsigned long long)upload_kinds[2],
               (unsigned long long)upload_kinds[3], (unsigned long long)upload_kinds[4], (unsigned long long)upload_kinds[5], (unsigned long long)upload_kinds[1]);
        printf("%llu dispatches, at the end given back %016llx\n", (unsigned long long)count[8], (unsigned long long)gone);
        run_folder_left(dir);
        return 0;
    }
    return 0;
}
