// SPDX-License-Identifier: GPL-3.0-only
// What vka_nanscan.c did before nanscan.rs, for compare_nanscan.c: its code without the pipelines and the ASTC check, the dispatch and the replay replaced by the test's.
enum { NBATCH = 16, MAXR = 1024, NKEY = 8, MAXSPLIT = 256 };
typedef struct { uint32_t nan, inf, first, pad, nz[4], mx[4]; } res_t;   // nz, mx: per channel, texels with |c| > 1/1024 and the largest |c| (float bits)
typedef struct { uint64_t frame, serial; uint32_t pass, fmt, w, h, lv, layer, d0, ndraws, nkeys; uint64_t vs[NKEY], fs[NKEY]; int bind, tid; uint32_t dz; uint64_t stats; } rec_t;   // stats: DM_VK_TEX_STATS's fragment shader (0: a NaN scan)
typedef struct { rec_t r[MAXR]; int n; res_t *res; uint64_t off; } batch_t;
static batch_t g_b[NBATCH]; static unsigned g_bi;
static uint32_t g_pass; static uint64_t g_pvs[NKEY], g_pfs[NKEY]; static uint32_t g_pn, g_pdraws, g_d0;   // g_pdraws: draws of the game's pass so far, g_d0: the segment's first
static uint64_t g_probe, g_from_frame; static uint32_t g_big; static int g_split, g_nsplit; static uint32_t g_step = 64, g_from, g_to = UINT32_MAX; static uint64_t g_only;
static _Atomic int g_lines; static int g_maxl = 200;
static uint32_t g_ts_gen = UINT32_MAX; static uint64_t g_ts_keys[NKEY], g_ts_last[NKEY]; static int g_ts_n;
static _Atomic int g_ts_lines;   // DM_VK_TEX_STATS (replay thread)
static struct { uint64_t fs; int bind, tid; } g_ts_seen[512]; static int g_ts_nseen;   // DM_VK_TEX_STATS: descriptions logged

static int old_nan_on(void) {
    static int v = -1; if (v >= 0) return v;
    const struct PnEngineConfig *cfg = vka_rt_cfg();
    int lvl = cfg ? cfg->exec.nanscan_level : 0;
    v = lvl > 0 && push_desc ? lvl : 0;
    if (v >= 2 && cfg) {
        if (cfg->exec.nanscan_step > 0) g_step = cfg->exec.nanscan_step;
        g_only = cfg->exec.nanscan_serial;
        g_from = cfg->exec.nanscan_draws_from;
        g_to = cfg->exec.nanscan_draws_to;
        VLOG("DM_VK_NANSCAN=2: passes split every %u draws in draws %u-%u of a pass%s, at most %d splits a submission", g_step, g_from, g_to, g_only ? " into DM_VK_NANSCAN_SERIAL" : "", MAXSPLIT);
    } else if (v) VLOG("DM_VK_NANSCAN: every pass's float attachments are scanned for NaN / infinite texels");
    uint32_t big_bits = cfg ? cfg->exec.nanscan_big_bits : 0;
    float bf = 0.0f; memcpy(&bf, &big_bits, sizeof bf);   // finite texels above this count as infinite: values out of a shader's range
    if (v && bf > 0) { memcpy(&g_big, &bf, 4); VLOG("DM_VK_NANSCAN big=: texels above %g count as infinite", bf); }
    { int ml = cfg ? cfg->exec.nanscan_lines : 0; if (ml > 0) g_maxl = ml; }   // the lines logged in all (default 200)
    int64_t ff = cfg ? cfg->exec.nanscan_from_frame : -1;
    if (v && ff >= 0) { g_from_frame = (uint64_t)ff; VLOG("DM_VK_NANSCAN from=: scans from frame %llu", (unsigned long long)g_from_frame); }
    return v;
}
// DM_VK_NANSCAN=2, after a draw: 1 = end the Vulkan pass now for a scan (the game's pass goes on)
static int old_nan_split(vka_img *const *ims, int n) {
    uint32_t i = g_pdraws;   // the draws of the game's pass so far
    if (i <= g_from || i > g_to || (i - g_from) % g_step) return 0;
    if (g_nsplit >= MAXSPLIT) { static _Atomic int n; if (!atomic_exchange(&n, 1)) VLOG("NaN scan: %d splits in one submission, no more in it (at draw %u of pass %u)", MAXSPLIT, i, g_pass); return 0; }
    if (g_only) { int k = 0; while (k < n && !(ims[k] && ims[k]->serial == g_only)) k++; if (k == n) return 0; }   // DM_VK_NANSCAN_SERIAL: only passes into that image
    g_nsplit++; g_split = 1; return 1;
}
static void old_nan_draw(uint64_t vs, uint64_t fs) {
    g_pdraws++;   // counted before the draw records: a draw skipped after this still has its index
    for (uint32_t i = 0; i < g_pn; i++) if (g_pvs[i] == vs && g_pfs[i] == fs) return;
    if (g_pn < NKEY) { g_pvs[g_pn] = vs; g_pfs[g_pn] = fs; g_pn++; }
}
// One dispatch: level lv, layer l0 of im into the batch's next result
static int scan_one(void *cb, batch_t *b, vka_img *im, uint32_t lv, uint32_t l0, uint32_t pass, int bind, int tid, uint64_t stats) {
    if (b->n == MAXR) return 0;
    int v3 = im->d.target == 2;   // a whole level of a 3D texture (inputs only)
    if (view_fails(im, lv, l0)) return 0;
    uint32_t w = im->w >> lv ? im->w >> lv : 1, h = im->h >> lv ? im->h >> lv : 1, dz = v3 ? (im->depth >> lv ? im->depth >> lv : 1) : 1;
    int k = b->n++;
    b->res[k] = (res_t){0, 0, 0xffffffffu, 0, {0}, {0}};
    b->r[k] = (rec_t){vka_frame(), im->serial, pass, (uint32_t)im->d.format, w, h, lv, l0, g_d0, g_pdraws, g_pn, {0}, {0}, bind, tid, dz, stats};
    memcpy(b->r[k].vs, g_pvs, sizeof g_pvs); memcpy(b->r[k].fs, g_pfs, sizeof g_pfs);
    saw(cb, im, lv, l0, w, h, v3 ? dz : 0, g_big, (uint32_t)(b - g_b) * MAXR + (uint32_t)k);   // the dispatch
    return 1;
}
// DM_VK_NANSCAN_FS=<fragment shader key> (with DM_VK_NANSCAN=2): the first draw of each frame with that fragment shader has its sampled float textures scanned before it
// (every level and layer, outside the pass): which input holds NaN / infinite texels. 1 = this draw is one (the caller ends the pass and calls old_nan_inputs)
static int old_nan_probe(uint64_t fs) {
    static uint64_t last = ~0ull; static int init; uint64_t key = g_probe;
    if (!init) {
        init = 1;
        const struct PnEngineConfig *cfg = vka_rt_cfg();
        if (cfg) g_probe = key = cfg->exec.nanscan_fs;
    }
    if (!key || fs != key || last == vka_frame()) return 0;
    last = vka_frame(); return 1;
}
// DM_VK_TEX_STATS: 1 = set (its keys parsed again after each live change)
static int old_texstats_on(void) {
    struct PnLiveControls *live = vka_rt_live();
    if (!live) return 0;
    uint32_t g = atomic_load_explicit(&live->generation, memory_order_acquire);
    if (g != g_ts_gen) {
        g_ts_gen = g;
        uint32_t cnt = atomic_load_explicit(&live->tex_stats_count, memory_order_acquire);
        int n = (int)(cnt < (uint32_t)NKEY ? cnt : (uint32_t)NKEY);
        for (int i = 0; i < n; i++) g_ts_keys[i] = atomic_load_explicit(&live->tex_stats_keys[i], memory_order_relaxed);
        static uint64_t prev[NKEY]; static int nprev = -1; int changed = n != nprev; for (int i = 0; !changed && i < n; i++) changed = prev[i] != g_ts_keys[i];
        if (changed) {
            memcpy(prev, g_ts_keys, sizeof prev); nprev = n; atomic_store(&g_ts_lines, 0); memset(g_ts_last, 0xff, sizeof g_ts_last); g_ts_nseen = 0;
            if (n) VLOG("tex stats: from frame %llu, the inputs of %d fragment shader(s) (first %016llx) are scanned before their first draw of each frame (DM_VK_TEX_STATS)", (unsigned long long)vka_frame(), n, (unsigned long long)g_ts_keys[0]);
        }
        g_ts_n = n;
    }
    return g_ts_n > 0 && push_desc;
}
// DM_VK_TEX_STATS: 1 = this draw's fragment shader is one, its first draw this frame, and lines are left (the caller ends the pass and calls old_nan_inputs)
static int old_texstats_probe(uint64_t fs) {
    struct PnLiveControls *live = vka_rt_live();
    int lim = live ? atomic_load_explicit(&live->tex_stats_lines, memory_order_relaxed) : 200;
    if (!old_texstats_on() || 0 || atomic_load(&g_ts_lines) >= lim) return 0;
    uint32_t max_draws = live ? atomic_load_explicit(&live->tex_stats_draws, memory_order_relaxed) : 1u;
    static uint32_t ndr[NKEY];   // DM_VK_TEX_STATS_DRAWS (live, default 1): draws of this fragment shader scanned this frame so far
    for (int i = 0; i < g_ts_n; i++) if (g_ts_keys[i] == fs) {
        if (g_ts_last[i] != vka_frame()) { g_ts_last[i] = vka_frame(); ndr[i] = 0; }
        if (ndr[i] >= max_draws) return 0;
        ndr[i]++; return 1;
    }
    return 0;
}
static int old_texstats_room(void) {   // counts a line only while below the limit, so a larger DM_VK_TEX_STATS_LINES set later gives room again
    struct PnLiveControls *live = vka_rt_live();
    int lim = live ? atomic_load_explicit(&live->tex_stats_lines, memory_order_relaxed) : 200;
    int n = atomic_load(&g_ts_lines);
    while (n < lim) if (atomic_compare_exchange_weak(&g_ts_lines, &n, n + 1)) return 1;
    return 0;
}
// DM_VK_TEX_STATS: 1 = texture ID tid has not been scanned yet this frame (at most 256 a frame), noted now
static int old_texstats_table_new(int tid) {
    static uint64_t fr = ~0ull; static int seen[256], n;
    if (fr != vka_frame()) { fr = vka_frame(); n = 0; }
    for (int i = 0; i < n; i++) if (seen[i] == tid) return 0;
    if (n == 256) return 0;
    seen[n++] = tid; return 1;
}
// DM_VK_TEX_STATS: 1 = the first time this (fragment shader, binding, texture ID) is seen since the switch was set: its description line is logged once (no line budget;
// at most 512 a value)
static int old_texstats_desc_new(uint64_t fs, int bind, int tid) {
    for (int i = 0; i < g_ts_nseen; i++) if (g_ts_seen[i].fs == fs && g_ts_seen[i].bind == bind && g_ts_seen[i].tid == tid) return 0;
    if (g_ts_nseen == 512) return 0;
    g_ts_seen[g_ts_nseen].fs = fs; g_ts_seen[g_ts_nseen].bind = bind; g_ts_seen[g_ts_nseen].tid = tid; g_ts_nseen++; return 1;
}
static void old_nan_inputs(void *cb, vka_img *const *ims, const int *binds, const int *tids, int n, uint64_t stats) {
    batch_t *b = &g_b[g_bi % NBATCH];
    int any = 0;
    for (int i = 0; i < n; i++) {
        vka_img *im = ims[i];
        if (!im || im->f.kind != 0 || im->samples > 1 || !(im->usage & 4)) continue;
        uint32_t nl = im->d.target == 2 ? 1 : im->layers;
        uint32_t nlv = stats ? 1 : im->levels;   // DM_VK_TEX_STATS: level 0 only
        for (uint32_t lv = 0; lv < nlv && lv < 14; lv++) for (uint32_t l = 0; l < nl && l < 6; l++) any |= scan_one(cb, b, im, lv, l, g_pass, binds[i], tids[i], stats);
    }
    barrier(any);
    if (stats) return;
    static _Atomic int k; if (atomic_fetch_add(&k, 1) < 2) VLOG("NaN scan: frame %llu: %d inputs of fragment shader %016llx scanned before its first draw (only those with NaN / infinite texels are logged)", (unsigned long long)vka_frame(), n, (unsigned long long)g_probe);
}
// After a pass ends (its writes made visible by the caller's barrier): one dispatch per float colour attachment
static void old_nan_pass(void *cb, vka_img *const *ims, const uint32_t *lvs, const uint32_t *l0s, int n) {
    batch_t *b = &g_b[g_bi % NBATCH];
    int split = g_split; g_split = 0;
    uint32_t pass = split ? g_pass : g_pass++;
    if (vka_frame() < g_from_frame) { g_pn = 0; g_pdraws = 0; g_d0 = 0; return; }   // DM_VK_NANSCAN from=: not yet
    int any = 0;
    for (int i = 0; i < n; i++) {
        vka_img *im = ims[i];
        if (!im || im->f.kind != 0 || im->samples > 1 || im->d.target == 2 || !(im->usage & 4) || b->n == MAXR) continue;
        any |= scan_one(cb, b, im, lvs[i], l0s[i], pass, -1, 0, 0);
    }
    barrier(any);
    g_pn = 0;
    if (split) g_d0 = g_pdraws; else { g_pdraws = 0; g_d0 = 0; }
}
// After a dispatch (DM_VK_NANSCAN): its float storage images, level 0 (each layer up to 6, a 3D one whole), logged as a pass whose only shader is the compute shader (vertex 0)
static void old_nan_dispatch(void *cb, uint64_t key, vka_img *const *ims, int n) {
    batch_t *b = &g_b[g_bi % NBATCH];
    if (vka_frame() < g_from_frame) return;
    uint64_t pvs[NKEY], pfs[NKEY]; uint32_t pn = g_pn, pd = g_pdraws, d0 = g_d0; memcpy(pvs, g_pvs, sizeof pvs); memcpy(pfs, g_pfs, sizeof pfs);   // (an open game pass's draws: kept)
    g_pvs[0] = 0; g_pfs[0] = key; g_pn = 1; g_pdraws = 1; g_d0 = 0;
    int any = 0;
    for (int i = 0; i < n; i++) {
        vka_img *im = ims[i]; int dup = 0;
        for (int j = 0; j < i; j++) dup |= ims[j] == im;
        if (!im || dup || im->f.kind != 0 || im->samples > 1 || !(im->usage & 4)) continue;
        uint32_t nl = im->d.target == 2 ? 1 : im->layers;
        for (uint32_t l = 0; l < nl && l < 6; l++) any |= scan_one(cb, b, im, 0, l, g_pass, -1, 0, 0);
    }
    barrier(any);
    memcpy(g_pvs, pvs, sizeof pvs); memcpy(g_pfs, pfs, sizeof pfs); g_pn = pn; g_pdraws = pd; g_d0 = d0;
}
static void report(void *arg) {
    batch_t *b = arg; done_results(b->res, (int)(b - g_b), b->n);
    for (int k = 0; k < b->n; k++) {
        const res_t *r = &b->res[k]; const rec_t *c = &b->r[k];
        if (c->stats) {   // DM_VK_TEX_STATS: every texture and layer, NaN or not
            if (!old_texstats_room()) return;
            uint64_t nt = (uint64_t)c->w * c->h * (c->dz ? c->dz : 1); float mx[4]; memcpy(mx, r->mx, sizeof mx);
            char dims[32]; snprintf(dims, sizeof dims, c->dz ? "%ux%ux%u" : "%ux%u", c->w, c->h, c->dz);
            VLOG("tex stats: frame %llu fragment %016llx binding %d texture ID %d serial %llu (format %#x %s level 0 layer %u): %llu texels; above 1/1024 x %.1f%% y %.1f%% z %.1f%% w %.1f%%; max x %g y %g z %g w %g; %u NaN + %u infinite",
                 (unsigned long long)c->frame, (unsigned long long)c->stats, c->bind, c->tid, (unsigned long long)c->serial, c->fmt, dims, c->layer, (unsigned long long)nt,
                 100.0 * r->nz[0] / (double)nt, 100.0 * r->nz[1] / (double)nt, 100.0 * r->nz[2] / (double)nt, 100.0 * r->nz[3] / (double)nt, mx[0], mx[1], mx[2], mx[3], r->nan, r->inf);
            continue;
        }
        if (!r->nan && !r->inf) continue;
        if (c->bind >= 0) {
            if (atomic_fetch_add(&g_lines, 1) >= g_maxl) return;
            VLOG("NaN scan: frame %llu pass %u (fragment %016llx): input binding %d texture ID %d serial %llu (format %#x %ux%u level %u layer %u): %u NaN + %u infinite texels, first at (%u, %u)",
                 (unsigned long long)c->frame, c->pass, (unsigned long long)g_probe, c->bind, c->tid, (unsigned long long)c->serial, c->fmt, c->w, c->h, c->lv, c->layer, r->nan, r->inf, r->first & 0xffff, r->first >> 16);
            continue;
        }
        if (old_nan_on() >= 2) {   // only where the count of this attachment grew since its previous scan in this submission
            int j = k - 1; while (j >= 0 && (b->r[j].serial != c->serial || b->r[j].lv != c->lv || b->r[j].layer != c->layer)) j--;
            if (j >= 0 && b->res[j].nan + b->res[j].inf >= r->nan + r->inf) continue;
        }
        if (atomic_fetch_add(&g_lines, 1) >= g_maxl) return;
        char keys[400] = ""; size_t o = 0;
        for (uint32_t i = 0; i < c->nkeys && o < sizeof keys - 40; i++) o += (size_t)snprintf(keys + o, sizeof keys - o, " %016llx/%016llx", (unsigned long long)c->vs[i], (unsigned long long)c->fs[i]);
        VLOG("NaN scan: frame %llu pass %u: %u NaN + %u infinite texels in serial %llu (format %#x %ux%u level %u layer %u), first at (%u, %u); draws %u-%u of the pass, vertex/fragment%s%s",
             (unsigned long long)c->frame, c->pass, r->nan, r->inf, (unsigned long long)c->serial, c->fmt, c->w, c->h, c->lv, c->layer, r->first & 0xffff, r->first >> 16, c->d0, c->ndraws, keys, c->nkeys == NKEY ? " …" : "");
    }
}
static void old_nan_commit(uint64_t fence) {   // the submission's batch is read when fence is done; the next submission starts a new batch
    batch_t *b = &g_b[g_bi % NBATCH];
    if (b->n) old_after((int)(b - g_b), fence);
    g_bi++; g_b[g_bi % NBATCH].n = 0; g_pass = 0; g_nsplit = 0;
}
