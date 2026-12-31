// new file. Resolution scale (DM_RES_SCALE=0.5 | 0.75 | 1.25 | 1.5 | 2, read once at the device's start): the game's render targets are made larger or
// smaller than the game asked for, for every game, without the game knowing. Part of vka_tex.c (included there: it works on the texture cache's own tables under its
// lock); the arithmetic is rt-texture/src/res_scale.rs, the hooks are in vka_draw.c (the pass, viewport, scissor, the shaders' support buffer), vka_exec.c (clears, copies) and
// vka_present.c (the crop).
//
// What it rests on: an image here is never the texture's storage (vka_tex.c: its own device memory, content copied in or drawn), so its size can differ from the
// texture's; and the translated shaders already carry Ryujinx's own resolution scale code, read from the support buffer (render_scale[0] divides gl_FragCoord.xy;
// render_scale[1 + i] scales the integer coordinates of a fetch from a plain 2D texture and unscales its size query), which the replay only had filled with 1.0.
//
// Which images: only one the GPU fills (content ST_ZERO, never uploaded from the storage), a plain 2D texture with one level, one layer and one sample, of a colour   // #734
// format the device can blit (float, normalized or integer: an integer one is blitted nearest, #703) or a depth format, not a GL texture's image (GL draws its memory), with none of the linear, image (shader storage), sparse or video flags, and not a power-of-two
// square (shadow maps, cube faces, bakes: scaling those costs memory for nothing on screen; DM_RES_SCALE_POT=1 takes them too). It is scaled at its first use as a
// render target (or as the other side of a copy with a scaled image), never when it is made: a texture that is only ever sampled or uploaded stays as it is.
//
// One scale per pass: the targets of a pass are all scaled or all not (vka_draw.c vka_rp_rs). A scaled image that meets a use this slice has no scaled form of is
// made 1x again, its content kept, and its shape (size, format, flags) goes into the deny table so the next image of that shape starts and stays at 1x: nothing
// changes scale every frame. The reasons are counted (RS_WHY_*) and the first 16 of each logged; the `res scale:` line of the replay statistics has the totals.
//
// A change of scale makes the image again (as img_storage_upgrade and soft_harden do): a new VkImage of the other size, the content blitted (linear for colour,
// nearest for depth and stencil where the format has blits, else the new image starts cleared, logged once), swapped in place so every texture, view and pool slot
// follows. A holder outside the recording thread (the present, frame generation, a texel read) reads the image's size and handle together under vka_rs_mu, which the
// change only tries to take: when it cannot, the change is not made this time and its caller leaves its work out once (counted as busy / skipped).
//
// Lifetimes, as in every place that gives an image another VkImage (img_take): the new vka_img from img_create is in no table (the
// serial map and the live list take an image only in vka_tex_get), so after the swap it is only the holder of the old VkImage, its memory and its views, destroyed
// once: by the callback queued for the submission after the last one reserved, or, while im is held, from im->zold when the last holder lets go (pn_vkb_tex_unhold) or
// im itself goes (pn_vkb_tex_image_destroy). im keeps its identity: its references, holds, map entries, place in the live list and lingering are untouched. Nothing is evicted
// here (no prune: the next new image's creation makes room), so no other image is freed while a caller holds pointers from this pass.
// DM_RES_SCALE and DM_RES_SCALE_POT (restart only) come from rt-config's startup string table; a build without it reads them as unset (off)
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#define RS_ENV_STR(id) vka_rt_str(PnConfigStrId_##id)
#else
#define RS_ENV_STR(id) ((const char *)NULL)
#endif
uint32_t vka_rs_q = PN_TEX_RS_ONE;
vka_rs_stat vka_rs_st;
_Atomic uint32_t vka_rs_sh[3];
pthread_mutex_t vka_rs_mu = PTHREAD_MUTEX_INITIALIZER;
static PnTexRsDeny g_rs_deny;   // (under g_tmu)
static const char *const g_rs_why[RS_WHY_N] = {"its pass has a target that cannot be scaled", "a buffer is copied into it", "it is copied into a buffer", "a shader writes it as an image",
                                               "a copy with an unscaled image that a blit cannot convert", "a multisample resolve into it", "a shader fetches from it by pixel beside unscaled textures",
                                               "an upscaler stand-in reads or writes it", "its storage is uploaded into it"};
static const char *const g_rs_short[RS_WHY_N] = {"pass mix", "B2T", "T2B", "storage", "copy kind", "resolve", "fetch mix", "stand-in", "upload"};
static int rs_blit_ok(VkFormat f) { VkFormatFeatureFlags ff = feats(f); return (ff & VK_FORMAT_FEATURE_BLIT_SRC_BIT) && (ff & VK_FORMAT_FEATURE_BLIT_DST_BIT); }
// The device's start (vka_tex_init): the factor, and which depth formats can be blitted, said in every run so the first log of a device
// tells whether a depth target keeps its content when it changes scale
static void vka_rs_init(void) {
    static const struct { VkFormat f; const char *n; } df[] = {{VK_FORMAT_D16_UNORM, "D16"}, {VK_FORMAT_X8_D24_UNORM_PACK32, "X8D24"}, {VK_FORMAT_D32_SFLOAT, "D32F"}, {VK_FORMAT_S8_UINT, "S8"},
                                                               {VK_FORMAT_D24_UNORM_S8_UINT, "D24S8"}, {VK_FORMAT_D32_SFLOAT_S8_UINT, "D32FS8"}};
    char b[256]; size_t k = 0; b[0] = 0;
    for (size_t i = 0; i < sizeof df / sizeof *df && k < sizeof b; i++) {
        VkFormatProperties p = {0}; vk.vkGetPhysicalDeviceFormatProperties(V.pd, df[i].f, &p); VkFormatFeatureFlags ff = p.optimalTilingFeatures;
        int at = (ff & VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT) != 0, s = (ff & VK_FORMAT_FEATURE_BLIT_SRC_BIT) != 0, d = (ff & VK_FORMAT_FEATURE_BLIT_DST_BIT) != 0;
        k += (size_t)snprintf(b + k, sizeof b - k, "%s%s %s", i ? ", " : "", df[i].n, !at ? "no attachment" : s && d ? "blit" : s ? "blit source only" : d ? "blit destination only" : "no blit");
    }
    VLOG("res scale: depth and stencil formats of this device: %s (a scaled depth target keeps its content across a change of scale only with a blit)", b);
    const char *vka_hal_res_scale(void), *e = vka_hal_res_scale(); uint32_t q = pn_tex_rs_parse(e);
    if (e && *e && q == PN_TEX_RS_ONE && strtod(e, NULL) != 1.0) VRED("res scale: DM_RES_SCALE=%s is not one of 0.5, 0.75, 1, 1.25, 1.5, 2: off", e);
    if (q == PN_TEX_RS_ONE) return;
    vka_rs_q = q;
    VLOG("res scale: x%.2f (DM_RES_SCALE=%s): render targets are made at %u/4 of the size the game asks for (a 1920x1080 target: %ux%u), from their first use as a target; restart only",
         q / 4.0, e, q, pn_tex_rs_dim(1920, q), pn_tex_rs_dim(1080, q));
}
// im may be scaled: what it is and how it is filled, and its shape is not denied. Caller holds g_tmu
static int rs_can_locked(vka_img *im) {
    if (im->rs_no || !im->inited) return 0;
    const nvn_texdesc *d = &im->d; int no = 0;
    static int pot = -1; if (pot < 0) { const char *e = RS_ENV_STR(ResScalePot); pot = e && atoi(e) != 0; }
    uint32_t lim = V.props.limits.maxImageDimension2D;
    if (im->mode != ST_ZERO || im->from_mem || im->track || im->vtrack || im->wt || im->is_video || im->rs || im->vpool || im->soft || im->base) no = 1;   // not GPU content alone
    else if (im->gl_ahb) no = 1;   // a GL texture's image (img_create_gl): its memory is GL's AHardwareBuffer, which GL keeps drawing into; a scaled image made again by img_create would hold one copy of it and never see GL's later frames (NARUTO X BORUTO's menus and text gone at any scale but 1x, #1596 #3364)
    else if (d->target != NVN_TEXTURE_TARGET_2D || im->layers != 1 || im->levels != 1 || im->samples != 1 || im->depth != 1 || compressed(&im->f)) no = 1;   // #734
    else if (d->flags & (NVN_TEXTURE_FLAGS_LINEAR | NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET | NVN_TEXTURE_FLAGS_VIDEO_DECODE)) no = 1;
    else if (!pot && d->width == d->height && !(d->width & (d->width - 1))) no = 1;                      // a power-of-two square
    else if (pn_tex_rs_dim((uint32_t)d->width, vka_rs_q) > lim || pn_tex_rs_dim((uint32_t)d->height, vka_rs_q) > lim) no = 1;
    else if (im->f.kind <= 2 && !rs_blit_ok(im->f.vk)) no = 1;                                           // a colour format without blits: no scaled copy into or out of it (an integer one blits nearest, #703)   // #734
    else if (pn_tex_rs_denied(&g_rs_deny, (uint32_t)d->width, (uint32_t)d->height, (uint32_t)im->f.vk, (uint32_t)d->flags)) no = 1;
    if (!no && (im->usage & VK_IMAGE_USAGE_STORAGE_BIT) && !(d->flags & NVN_TEXTURE_FLAGS_IMAGE)) no = 1;   // (upgraded to storage without the IMAGE flag: stays at 1x)
    if (no) { im->rs_no = 1; return 0; }   // (none of these changes for an image; a shape denied later is found at the next question)
    return 1;
}
static void rs_event(const vka_img *im, int up, int why, uint32_t ow, uint32_t oh, const char *content) {
    uint64_t *n = up ? &vka_rs_st.up : &vka_rs_st.down[why];
    if ((*n)++ >= 16) return;
    char key[40] = ""; if (!up && why == RS_WHY_FETCH_MIX && vka_rs_st.ctx_key) snprintf(key, sizeof key, ", shader %016llx", (unsigned long long)vka_rs_st.ctx_key);
    if (up) VLOG("res scale: up: texture serial %llu %ux%u NVN format %#x (VkFormat %d) flags %#x: image %ux%u -> %ux%u, %.1f MiB, %s (frame %llu)", (unsigned long long)im->serial, im->d.width, im->d.height,
                 im->d.format, im->f.vk, im->d.flags, ow, oh, im->w, im->h, im->bytes / 1048576.0, content, (unsigned long long)vka_frame());
    else VLOG("res scale: down (%s): texture serial %llu %ux%u NVN format %#x (VkFormat %d) flags %#x: %s%s; image %ux%u -> %ux%u, %s; its shape stays at 1x from now on (frame %llu)", g_rs_short[why],
              (unsigned long long)im->serial, im->d.width, im->d.height, im->d.format, im->f.vk, im->d.flags, g_rs_why[why], key, ow, oh, im->w, im->h, content, (unsigned long long)vka_frame());
}
// The image made again at the other scale (up: scaled; else 1x, why = RS_WHY_*), its content kept, swapped in place. self: the holds the caller itself has on im
// (id_view's). Caller holds g_tmu; no render pass may be open in cb. 1 = done (or it is at that scale already), 0 = not, and not later either (up: it cannot be
// scaled; down: no image could be made), -1 = not this time (a holder is reading it)
int rs_set_locked(vka_img *im, VkCommandBuffer cb, int up, int why, int self) {
    if (!!im->rsc == !!up) return 1;
    if (!cb) return 0;
    if (up && !rs_can_locked(im)) return 0;
    uint64_t now = im->m.z ? im->m.size : im->bytes;
    if (up && g_tc.budget.limit && pn_tex_rs_bytes(now, vka_rs_q) > g_tc.budget.limit / 4) {   // one image of a quarter of all the cache may hold: not worth what it would push out
        if (vka_rs_st.up_no_mem++ < 16) VLOG("res scale: texture serial %llu %ux%u format %#x stays at 1x: scaled it would take %.0f MiB of the image cache's %llu MiB", (unsigned long long)im->serial,
                                             im->d.width, im->d.height, im->d.format, pn_tex_rs_bytes(now, vka_rs_q) / 1048576.0, (unsigned long long)(g_tc.budget.limit >> 20));
        im->rs_no = 1; return 0;
    }
    int locked = 0;
    if (im->holds > self) { if (pthread_mutex_trylock(&vka_rs_mu)) { vka_rs_st.busy++; return -1; } locked = 1; }
    tex_t t = {0}; t.serial = im->serial; t.mem = (uint8_t *)im->mem; t.d = im->d; t.L = im->L;
    if (up) t.d.flags &= ~NVN_TEXTURE_FLAGS_IMAGE;   // (scaled images drop eager storage use)
    else if (im->usage & VK_IMAGE_USAGE_STORAGE_BIT) t.d.flags |= NVN_TEXTURE_FLAGS_IMAGE;   // (down only: keep storage use)
    g_rswant = up; vka_img *n = img_create(&t, &im->f, 0); g_rswant = 0;
    if (!n) { if (locked) pthread_mutex_unlock(&vka_rs_mu);
              static _Atomic int k; if (atomic_fetch_add(&k, 1) < 8) VRED("res scale: texture serial %llu %ux%u format %#x: no image at %s could be made: it stays as it is", (unsigned long long)im->serial, im->d.width, im->d.height, im->d.format, up ? "the scaled size" : "1x");
              if (up) im->rs_no = 1;
              return 0; }
    vka_img_barrier(cb, n->img, n->aspect, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL);
    const char *content = pn_vkb_tex_image_rescale(im, n, cb);
    vka_barrier(cb);
    uint32_t ow = im->w, oh = im->h;
    if (im->m.z) vka_imem_zowned();   // (it leaves the zeroed memory it shared: the new image has its own)
    img_take(im, n);
    if (locked) pthread_mutex_unlock(&vka_rs_mu);
    if (!up) { int r = pn_tex_rs_deny(&g_rs_deny, (uint32_t)im->d.width, (uint32_t)im->d.height, (uint32_t)im->f.vk, (uint32_t)im->d.flags, (uint8_t)why); im->rs_no = 1;
               if (r < 0 && !vka_rs_st.deny_full++) VRED("res scale: the table of shapes kept at 1x is full (%d): further shapes may change scale again and again", PN_TEX_RS_DENY_MAX); }
    rs_event(im, up, why, ow, oh, content);
    return 1;
}
int vka_tex_rs_pair_denied(PnTexRsShape color, PnTexRsShape depth) { pthread_mutex_lock(&g_tmu); int denied = pn_tex_rs_pair_denied(&g_rs_deny, color, depth) && rs_blit_ok(color.fmt) && rs_blit_ok(depth.fmt); pthread_mutex_unlock(&g_tmu); return denied; }
int vka_tex_rs_can(vka_img *im) { if (!im || im->rs_no) return 0;   // (rs_no is set on the recording thread only, which is the one asking, as rsc in vka_tex_rs_up: a target that cannot be scaled costs a pass no lock)
    pthread_mutex_lock(&g_tmu); int r = rs_can_locked(im); pthread_mutex_unlock(&g_tmu); return r; }
int vka_tex_rs_up(vka_img *im, VkCommandBuffer cb) {
    if (!im || !vka_rs_on()) return 0;
    if (im->rsc) return 1;   // (changes on the recording thread only, which is the one asking)
    pthread_mutex_lock(&g_tmu); int r = rs_set_locked(im, cb, 1, 0, 0); follow_unlock(im, cb, r > 0); return r;
}
int vka_tex_rs_down(vka_img *im, VkCommandBuffer cb, int why) {
    if (!im || !im->rsc) return 1;
    pthread_mutex_lock(&g_tmu); int r = rs_set_locked(im, cb, 0, why, 0); follow_unlock(im, cb, r > 0); return r > 0;
}
// The `res scale:` line of the replay statistics (vka_exec.c gpb_set_frame, every 300 frames): empty while the scale is off
void vka_rs_stats(char *b, size_t n, double frames) {
    if (n) b[0] = 0;
    if (!vka_rs_on() || frames <= 0) return;
    static vka_rs_stat p;   // the counts at the last line (the per-frame rates)
    const vka_rs_stat *s = &vka_rs_st;
    int ni = 0; uint64_t by = 0;
    pthread_mutex_lock(&g_tmu);
    for (int i = 0; i < g_nlive; i++) if (g_live[i]->rsc) { ni++; by += g_live[i]->bytes; }
    uint32_t nd = g_rs_deny.n;
    pthread_mutex_unlock(&g_tmu);
    uint64_t downs = 0; for (int i = 0; i < RS_WHY_N; i++) downs += s->down[i];
    size_t k = (size_t)snprintf(b, n, "res scale: x%.2f, %d images scaled %.1f MiB (%.1f MiB at 1x); passes per frame %.1f scaled / %.1f at 1x / %.1f forced to 1x by a mix; scale-ups %llu (refused: memory %llu, busy %llu); scale-downs %llu [",
                                vka_rs_q / 4.0, ni, by / 1048576.0, by * 16.0 / (vka_rs_q * vka_rs_q) / 1048576.0, (s->pass_s - p.pass_s) / frames, (s->pass_1 - p.pass_1) / frames, (s->pass_forced - p.pass_forced) / frames,
                                (unsigned long long)s->up, (unsigned long long)s->up_no_mem, (unsigned long long)s->busy, (unsigned long long)downs);
    for (int i = 0; i < RS_WHY_N && k < n; i++) k += (size_t)snprintf(b + k, n - k, "%s%s %llu", i ? ", " : "", g_rs_short[i], (unsigned long long)s->down[i]);
    if (k < n) snprintf(b + k, n - k, "]; work left out %llu; shapes kept at 1x %u; converting copies per frame %.1f; draws and dispatches that fetch by pixel, per frame: all scaled %.1f / none %.1f / mixed %.1f; "
                        "shaders made %u: %u with the fetch helper, %u with a fetch or size query and no helper",
                        (unsigned long long)s->skip, nd, (s->conv - p.conv) / frames, (s->fd_all - p.fd_all) / frames, (s->fd_none - p.fd_none) / frames, (s->fd_mixed - p.fd_mixed) / frames,
                        (unsigned)atomic_load(&vka_rs_sh[0]), (unsigned)atomic_load(&vka_rs_sh[1]), (unsigned)atomic_load(&vka_rs_sh[2]));
    p = *s;
}
