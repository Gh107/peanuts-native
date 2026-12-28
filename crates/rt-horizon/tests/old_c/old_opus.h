// SPDX-License-Identifier: GPL-3.0-only
// engine/host/hle_codec.c as it was in C, by igawa6, without its comments and includes. compare_opus.c checks crates/rt-horizon/src/host_os/opus.rs against it. The file that includes
// it has the host's functions, LOG, die, pn_env_get, HLE_FORCE and HLE_FORCE_BIG.
HLE_FORCE("_ZN2nn5codec19HardwareOpusDecoderC1Ei", "hwopus service; replaced by the SDK software OpusDecoder (same IOpusDecoder virtual interface)",
          void, h_codec_HwOpusCtor, void *self, int option) {
    (void)option;
    static void (*soft_ctor)(void *);
    if (!soft_ctor && !(soft_ctor = guest_sym("_ZN2nn5codec11OpusDecoderC1Ev"))) die("missing the OpusDecoder constructor");
    soft_ctor(self);
}
#define SOFT_OPUS_STATE 0x200
static void *opus_fn(const char *name) { void *f = guest_sym(name); if (!f) die("sdk lacks %s", name); return f; }
static void *opus_soft(const void *hw) { void *s = objmap_get(hw); if (!s) die("Opus decoder %p was not initialized by the host", hw); return s; }
typedef struct { uint32_t magic; int rate, ch; void *st; } popus;
#define POPUS_MAGIC 0x53554f50u
static struct { int (*size)(int); int (*init)(void *, int32_t, int); int (*dec)(void *, const uint8_t *, int32_t, int16_t *, int, int); int (*ctl)(void *, int, ...); } g_po;
static int popus_game(const void *f) { module_t *m = f ? module_of(f) : NULL; return m && strcmp(m->name, "sdk"); }
static int popus_on(void) {
    static _Atomic int on = -1; int v = atomic_load(&on); if (v >= 0) return v;
    g_po.size = guest_sym("opus_decoder_get_size"); g_po.init = guest_sym("opus_decoder_init"); g_po.dec = guest_sym("opus_decode"); g_po.ctl = guest_sym("opus_decoder_ctl");
    const char *e = pn_env_get("DM_OPUS_SDK"); int game = popus_game(g_po.size) && popus_game(g_po.init) && popus_game(g_po.dec) && popus_game(g_po.ctl);
    v = game && !(e && atoi(e));
    if (atomic_exchange(&on, v) < 0) {
        module_t *m = g_po.dec ? module_of(g_po.dec) : NULL;
        LOG("codec: hardware Opus decoder through %s%s%s", v ? "the game's own libopus (opus_decode exported by " : "the sdk's software OpusDecoder", v && m ? m->name : "",
            v ? ")" : g_po.dec && !game ? " (the plain opus_* names are the sdk's own)" : "");
    }
    return v;
}
static popus *popus_of(const void *hw) { popus *p = objmap_get(hw); return p && p->magic == POPUS_MAGIC ? p : NULL; }
HLE_FORCE("_ZN2nn5codec36GetHardwareOpusDecoderWorkBufferSizeEiii", "hwopus service; work buffer computed for the software decoder", size_t, h_codec_HwOpusWorkSize, int rate, int ch, int option) {
    (void)option; size_t (*f)(int, int) = opus_fn("_ZN2nn5codec28GetOpusDecoderWorkBufferSizeEii"); return f(rate, ch);
}
HLE_FORCE("_ZN2nn5codec36GetHardwareOpusDecoderWorkBufferSizeEii", "hwopus service; work buffer computed for the software decoder (SDK 11 two-argument version)", size_t, h_codec_HwOpusWorkSize2,
          int rate, int ch) {
    size_t (*f)(int, int) = opus_fn("_ZN2nn5codec28GetOpusDecoderWorkBufferSizeEii"); return f(rate, ch);
}
HLE_FORCE_BIG("_ZN2nn5codec29InitializeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEiiPvmi", "hwopus service; replaced by the software OpusDecoder", int, h_codec_HwOpusInit,
          void *hw, int rate, int ch, void *buf, size_t size, int option) {
    (void)option; int r;
    if (popus_on()) {
        popus *p = popus_of(hw); if (!p) { if (objmap_get(hw)) die("Opus decoder %p initialized twice", hw); p = calloc(1, sizeof *p); objmap_put(hw, p); }
        int n = g_po.size(ch); free(p->st);
        *p = (popus){POPUS_MAGIC, rate, ch, n > 0 ? calloc(1, (size_t)n) : NULL};
        r = p->st && !g_po.init(p->st, rate, ch) ? 0 : 8;
        if (r) { objmap_del(hw); free(p->st); free(p); }
    } else {
    int (*f)(void *, int, int, void *, size_t) = opus_fn("_ZN2nn5codec21InitializeOpusDecoderEPNS0_15OpusDecoderTypeEiiPvm");
    void *s = objmap_get(hw); if (!s) { s = calloc(1, SOFT_OPUS_STATE); objmap_put(hw, s); }
    r = f(s, rate, ch, buf, size);
    }
    { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 16) LOG("codec: hardware Opus decoder %p: %d Hz, %d channels, work buffer %#zx: result %#x (%s)", hw, rate, ch, size, r, popus_on() ? "the game's libopus" : "software OpusDecoder"); }
    return r;
}
static int opus_mgr_dec_fini(void *gd); static int opus_mgr_dec_reset(void *gd);
HLE_FORCE("_ZN2nn5codec27FinalizeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeE", "hwopus service; software OpusDecoder", void, h_codec_HwOpusFini, void *hw) {
    if (opus_mgr_dec_fini(hw)) return;
    if (popus_of(hw)) { popus *p = objmap_del(hw); free(p->st); free(p); return; }
    void (*f)(void *) = opus_fn("_ZN2nn5codec19FinalizeOpusDecoderEPNS0_15OpusDecoderTypeE");
    void *s = objmap_del(hw); if (s) { f(s); free(s); }
}
HLE_FORCE("_ZN2nn5codec19HardwareOpusDecoder8FinalizeEv", "hwopus service; software OpusDecoder", void, h_codec_HwOpusClassFini, void *self) {
    h_codec_HwOpusFini((char *)self + 8);
}
HLE_FORCE_BIG("_ZN2nn5codec32GetHardwareOpusDecoderSampleRateEPKNS0_23HardwareOpusDecoderTypeE", "hwopus service; software OpusDecoder", int, h_codec_HwOpusRate, const void *hw) {
    { popus *p = popus_of(hw); if (p) return p->rate; if (popus_on()) return 0; }
    int (*f)(const void *) = opus_fn("_ZN2nn5codec24GetOpusDecoderSampleRateEPKNS0_15OpusDecoderTypeE"); return f(opus_soft(hw));
}
HLE_FORCE_BIG("_ZN2nn5codec34GetHardwareOpusDecoderChannelCountEPKNS0_23HardwareOpusDecoderTypeE", "hwopus service; software OpusDecoder", int, h_codec_HwOpusCh, const void *hw) {
    { popus *p = popus_of(hw); if (p) return p->ch; if (popus_on()) return 0; }
    int (*f)(const void *) = opus_fn("_ZN2nn5codec26GetOpusDecoderChannelCountEPKNS0_15OpusDecoderTypeE"); return f(opus_soft(hw));
}
HLE_FORCE_BIG("_ZN2nn5codec24ResetHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeE", "hwopus service; software OpusDecoder", void, h_codec_HwOpusReset, void *hw) {
    if (opus_mgr_dec_reset(hw)) return;
    { popus *p = popus_of(hw); if (p) { g_po.ctl(p->st, 4028); return; } if (popus_on()) return; }
    void (*f)(void *) = opus_fn("_ZN2nn5codec16ResetOpusDecoderEPNS0_15OpusDecoderTypeE"); f(opus_soft(hw));
}
HLE_FORCE_BIG("_ZN2nn5codec33DecodeOpusInterleavedWithHardwareEPNS0_23HardwareOpusDecoderTypeEPmPiPsmPKvm", "hwopus service; software OpusDecoder", int, h_codec_HwOpusDecode,
          void *hw, size_t *consumed, int *samples, int16_t *out, size_t out_size, const void *in, size_t in_size) {
    int r; popus *p = popus_of(hw);
    if (p) {
        const uint8_t *b = in; uint32_t n = in && in_size >= 8 ? (uint32_t)b[0] << 24 | b[1] << 16 | b[2] << 8 | b[3] : 0; int ok = in && in_size >= 8 && n <= in_size - 8;
        int got = ok ? g_po.dec(p->st, b + 8, (int32_t)n, out, (int)(out_size / 2 / (size_t)p->ch), 0) : -1;
        r = !ok ? 6 : got < 0 ? 4 : 0;
        if (!r) { if (consumed) *consumed = 8 + (size_t)n; if (samples) *samples = got; }
    } else if (popus_on()) {
        r = 4;
    } else {
    int (*f)(void *, size_t *, int *, int16_t *, size_t, const void *, size_t) = opus_fn("_ZN2nn5codec21DecodeOpusInterleavedEPNS0_15OpusDecoderTypeEPmPiPsmPKvm");
    r = f(opus_soft(hw), consumed, samples, out, out_size, in, in_size);
    }
    {
        static _Atomic uint64_t bw[5], n, bad, smp; static const char *nm[5] = {"narrowband", "mediumband", "wideband", "superwideband", "fullband"};
        if (in && in_size > 8) { unsigned c = ((const uint8_t *)in)[8] >> 3; int k = c < 12 ? c / 4 : c < 16 ? 3 + (c >= 14) : c < 20 ? 0 : c < 24 ? 2 : c < 28 ? 3 : 4; atomic_fetch_add(&bw[k], 1); }
        if (r) atomic_fetch_add(&bad, 1); else if (samples) atomic_fetch_add(&smp, (uint64_t)*samples);
        { static FILE *df; static int on = -1; if (on < 0) { const char *e = pn_env_get("DM_OPUS_DUMP"); on = e && (df = fopen(e, "wb")); }
          if (df && !r && samples && out) { int32_t h[5] = {h_codec_HwOpusRate(hw), h_codec_HwOpusCh(hw), (int32_t)in_size, *samples, 0}; uint64_t id = (uint64_t)(uintptr_t)hw;
              fwrite("OPKT", 1, 4, df); fwrite(&id, 8, 1, df); fwrite(h, 4, 5, df); fwrite(in, 1, in_size, df); fwrite(out, 2, (size_t)*samples * (size_t)h[1], df); } }
        if (atomic_fetch_add(&n, 1) % 2000 == 1999) LOG("codec: Opus packets %llu: %s %llu, %s %llu, %s %llu, %s %llu, %s %llu; failed %llu; %llu samples a channel out", (unsigned long long)atomic_load(&n),
            nm[0], (unsigned long long)bw[0], nm[1], (unsigned long long)bw[1], nm[2], (unsigned long long)bw[2], nm[3], (unsigned long long)bw[3], nm[4], (unsigned long long)bw[4], (unsigned long long)bad, (unsigned long long)smp);
    }
    return r;
}
HLE_FORCE("_ZN2nn5codec30HardwareOpusMultiStreamDecoderC1Ei", "hwopus service; replaced by the SDK software OpusMultiStreamDecoder (same virtual interface)",
          void, h_codec_HwOpusMsCtor, void *self, int option) {
    (void)option; void (*f)(void *) = opus_fn("_ZN2nn5codec22OpusMultiStreamDecoderC1Ev"); f(self);
}
HLE_FORCE("_ZN2nn5codec47GetHardwareOpusMultiStreamDecoderWorkBufferSizeEiiii", "hwopus service; work buffer computed for the software decoder", size_t, h_codec_HwOpusMsWorkSize,
          int rate, int ch, int streams, int stereo) {
    size_t (*f)(int, int, int, int) = opus_fn("_ZN2nn5codec39GetOpusMultiStreamDecoderWorkBufferSizeEiiii"); return f(rate, ch, streams, stereo);
}
HLE_FORCE("_ZN2nn5codec47GetHardwareOpusMultiStreamDecoderWorkBufferSizeEiiiii", "hwopus service; work buffer computed for the software decoder", size_t, h_codec_HwOpusMsWorkSize5,
          int rate, int ch, int streams, int stereo, int option) {
    (void)option; size_t (*f)(int, int, int, int) = opus_fn("_ZN2nn5codec39GetOpusMultiStreamDecoderWorkBufferSizeEiiii"); return f(rate, ch, streams, stereo);
}
HLE_FORCE("_ZN2nn5codec40InitializeHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeEiiiiPKhPvmi", "hwopus service; replaced by the software OpusMultiStreamDecoder",
          int, h_codec_HwOpusMsInit, void *hw, int rate, int ch, int streams, int stereo, const uint8_t *mapping, void *buf, size_t size, int option) {
    (void)option; int (*f)(void *, int, int, int, int, const uint8_t *, void *, size_t) = opus_fn("_ZN2nn5codec32InitializeOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeEiiiiPKhPvm");
    void *s = objmap_get(hw); if (!s) { s = calloc(1, SOFT_OPUS_STATE); objmap_put(hw, s); }
    return f(s, rate, ch, streams, stereo, mapping, buf, size);
}
HLE_FORCE("_ZN2nn5codec38FinalizeHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeE", "hwopus service; software OpusMultiStreamDecoder", void, h_codec_HwOpusMsFini, void *hw) {
    void (*f)(void *) = opus_fn("_ZN2nn5codec30FinalizeOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeE");
    void *s = objmap_del(hw); if (s) { f(s); free(s); }
}
HLE_FORCE("_ZN2nn5codec43GetHardwareOpusMultiStreamDecoderSampleRateEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", "hwopus service; software OpusMultiStreamDecoder", int, h_codec_HwOpusMsRate, const void *hw) {
    int (*f)(const void *) = opus_fn("_ZN2nn5codec35GetOpusMultiStreamDecoderSampleRateEPKNS0_26OpusMultiStreamDecoderTypeE"); return f(opus_soft(hw));
}
HLE_FORCE("_ZN2nn5codec45GetHardwareOpusMultiStreamDecoderChannelCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", "hwopus service; software OpusMultiStreamDecoder", int, h_codec_HwOpusMsCh, const void *hw) {
    int (*f)(const void *) = opus_fn("_ZN2nn5codec37GetOpusMultiStreamDecoderChannelCountEPKNS0_26OpusMultiStreamDecoderTypeE"); return f(opus_soft(hw));
}
HLE_FORCE("_ZN2nn5codec49GetHardwareOpusMultiStreamDecoderTotalStreamCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", "hwopus service; software OpusMultiStreamDecoder", int, h_codec_HwOpusMsTotal, const void *hw) {
    int (*f)(const void *) = opus_fn("_ZN2nn5codec41GetOpusMultiStreamDecoderTotalStreamCountEPKNS0_26OpusMultiStreamDecoderTypeE"); return f(opus_soft(hw));
}
HLE_FORCE("_ZN2nn5codec50GetHardwareOpusMultiStreamDecoderStereoStreamCountEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", "hwopus service; software OpusMultiStreamDecoder", int, h_codec_HwOpusMsStereo, const void *hw) {
    int (*f)(const void *) = opus_fn("_ZN2nn5codec42GetOpusMultiStreamDecoderStereoStreamCountEPKNS0_26OpusMultiStreamDecoderTypeE"); return f(opus_soft(hw));
}
HLE_FORCE("_ZN2nn5codec35ResetHardwareOpusMultiStreamDecoderEPNS0_34HardwareOpusMultiStreamDecoderTypeE", "hwopus service; software OpusMultiStreamDecoder", void, h_codec_HwOpusMsReset, void *hw) {
    void (*f)(void *) = opus_fn("_ZN2nn5codec27ResetOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeE"); f(opus_soft(hw));
}
HLE_FORCE("_ZN2nn5codec44DecodeOpusMultiStreamInterleavedWithHardwareEPNS0_34HardwareOpusMultiStreamDecoderTypeEPmPiPsmPKvm", "hwopus service; software OpusMultiStreamDecoder", int, h_codec_HwOpusMsDecode,
          void *hw, size_t *consumed, int *samples, int16_t *out, size_t out_size, const void *in, size_t in_size) {
    int (*f)(void *, size_t *, int *, int16_t *, size_t, const void *, size_t) = opus_fn("_ZN2nn5codec32DecodeOpusMultiStreamInterleavedEPNS0_26OpusMultiStreamDecoderTypeEPmPiPsmPKvm");
    return f(opus_soft(hw), consumed, samples, out, out_size, in, in_size);
}
HLE_FORCE("_ZN2nn5codec47GetHardwareOpusMultiStreamDecoderProcessingTimeEPKNS0_34HardwareOpusMultiStreamDecoderTypeE", "hwopus service; no hardware decode time", int64_t, h_codec_HwOpusMsTime, const void *hw) {
    (void)hw; return 0;
}
#define OPUS_MAX_PACKET 0x1800
#define OPUS_MAX_PCM (960 * 2 * 2 * 3)
typedef struct opus_req { struct opus_req *next; size_t n; int samples; uint8_t data[]; } opus_req;
typedef struct opus_mgr opus_mgr;
typedef struct opus_dec { const void *gd; struct opus_dec *next_all; opus_mgr *m; void *soft; void *work; int ch; opus_req *wait, *wait_tail, *done, *done_tail; int nwait, ndone; } opus_dec;
struct opus_mgr { pthread_mutex_t lock; void *event; int io_total, io_used, ndec, cap; opus_dec **dec; };
static opus_mgr *opus_mgr_of(const void *gm) { opus_mgr *m = *(opus_mgr *const *)gm; if (!m) die("Opus decoder manager %p was not initialized by the host", gm); return m; }
static pthread_mutex_t g_mdec_lock = PTHREAD_MUTEX_INITIALIZER;
static opus_dec *g_mdecs;
static opus_dec *opus_mdec_find(const void *gd, int take) {
    pthread_mutex_lock(&g_mdec_lock);
    opus_dec **pp = &g_mdecs; while (*pp && (*pp)->gd != gd) pp = &(*pp)->next_all;
    opus_dec *d = *pp; if (d && take) *pp = d->next_all;
    pthread_mutex_unlock(&g_mdec_lock);
    return d;
}
static opus_dec *opus_dec_of(const void *gd) { opus_dec *d = opus_mdec_find(gd, 0); if (!d) die("Opus decoder %p was not initialized by the host", gd); return d; }
static void opus_free_list(opus_req *r) { while (r) { opus_req *n = r->next; free(r); r = n; } }
HLE_FORCE("_ZN2nn5codec43GetHardwareOpusDecoderManagerWorkBufferSizeEiiNS_8TimeSpanEii", "hwopus service; the host keeps the manager's state, the work buffer is not used",
          size_t, h_codec_HwOpusMgrWorkSize, int rate, int ch, int64_t frame, int decoders, int io) {
    (void)rate; (void)ch; (void)frame; (void)decoders; (void)io; return 0x1000;
}
HLE_FORCE("_ZN2nn5codec36InitializeHardwareOpusDecoderManagerEPNS0_30HardwareOpusDecoderManagerTypeEPNS_2os15SystemEventTypeEiiNS_8TimeSpanEiiPvm",
          "hwopus service; decoded by the software OpusDecoder in ExecuteHardwareOpusDecoderDecoding", int, h_codec_HwOpusMgrInit,
          void *gm, void *event, int rate, int ch, int64_t frame, int decoders, int io, void *buf, size_t size) {
    (void)rate; (void)ch; (void)frame; (void)buf; (void)size;
    opus_mgr *m = calloc(1, sizeof *m); if (!m) die("Opus manager calloc");
    pthread_mutex_init(&m->lock, NULL); m->event = event; m->io_total = io; m->cap = decoders > 0 ? decoders : 1;
    if (!(m->dec = calloc((size_t)m->cap, sizeof *m->dec))) die("Opus manager calloc");
    hle_bind_system_event(event, 1);
    *(opus_mgr **)gm = m;
    return 0;
}
HLE_FORCE("_ZN2nn5codec34FinalizeHardwareOpusDecoderManagerEPNS0_30HardwareOpusDecoderManagerTypeE", "hwopus service; host manager state", void, h_codec_HwOpusMgrFini, void *gm) {
    opus_mgr *m = *(opus_mgr **)gm; if (!m) return;
    for (int i = 0; i < m->ndec; i++) if (m->dec[i]) m->dec[i]->m = NULL;
    *(opus_mgr **)gm = NULL; pthread_mutex_destroy(&m->lock); free(m->dec); free(m);
}
HLE_FORCE("_ZN2nn5codec46GetHardwareOpusDecoderManagerFreeIoBufferCountEPKNS0_30HardwareOpusDecoderManagerTypeE", "hwopus service; host manager state", int, h_codec_HwOpusMgrFreeIo, const void *gm) {
    opus_mgr *m = opus_mgr_of(gm); pthread_mutex_lock(&m->lock); int n = m->io_total - m->io_used; pthread_mutex_unlock(&m->lock); return n;
}
HLE_FORCE("_ZN2nn5codec29InitializeHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEiiNS_8TimeSpanEPNS0_30HardwareOpusDecoderManagerTypeE",
          "hwopus service; replaced by the software OpusDecoder (manager form)", int, h_codec_HwOpusMgrDecInit, void *gd, int rate, int ch, int64_t frame, void *gm) {
    (void)frame;
    opus_mgr *m = opus_mgr_of(gm);
    size_t (*wsize)(int, int) = opus_fn("_ZN2nn5codec28GetOpusDecoderWorkBufferSizeEii");
    int (*init)(void *, int, int, void *, size_t) = opus_fn("_ZN2nn5codec21InitializeOpusDecoderEPNS0_15OpusDecoderTypeEiiPvm");
    opus_dec *d = calloc(1, sizeof *d); if (!d) die("Opus decoder calloc");
    size_t ws = wsize(rate, ch);
    if (!(d->soft = calloc(1, SOFT_OPUS_STATE)) || !(d->work = calloc(1, ws))) die("Opus decoder calloc");
    int r = init(d->soft, rate, ch, d->work, ws);
    if (r) { free(d->work); free(d->soft); free(d); return r; }
    d->m = m; d->ch = ch; d->gd = gd;
    pthread_mutex_lock(&m->lock);
    if (m->ndec == m->cap) { m->cap *= 2; if (!(m->dec = realloc(m->dec, (size_t)m->cap * sizeof *m->dec))) die("Opus manager realloc"); }
    m->dec[m->ndec++] = d;
    pthread_mutex_unlock(&m->lock);
    if (opus_mdec_find(gd, 0)) die("Opus decoder %p initialized twice without Finalize", gd);
    pthread_mutex_lock(&g_mdec_lock); d->next_all = g_mdecs; g_mdecs = d; pthread_mutex_unlock(&g_mdec_lock);
    return 0;
}
static void opus_dec_clear(opus_dec *d) {
    if (d->m) d->m->io_used -= d->nwait + d->ndone;
    opus_free_list(d->wait); opus_free_list(d->done);
    d->wait = d->wait_tail = d->done = d->done_tail = NULL; d->nwait = d->ndone = 0;
}
static int opus_mgr_dec_fini(void *gd) {
    opus_dec *d = opus_mdec_find(gd, 1); if (!d) return 0;
    void (*fini)(void *) = opus_fn("_ZN2nn5codec19FinalizeOpusDecoderEPNS0_15OpusDecoderTypeE");
    opus_mgr *m = d->m;
    if (m) {
        pthread_mutex_lock(&m->lock); opus_dec_clear(d);
        for (int i = 0; i < m->ndec; i++) if (m->dec[i] == d) { m->dec[i] = m->dec[--m->ndec]; break; }
        pthread_mutex_unlock(&m->lock);
    } else opus_dec_clear(d);
    fini(d->soft); free(d->soft); free(d->work); free(d);
    return 1;
}
static int opus_mgr_dec_reset(void *gd) {
    opus_dec *d = opus_mdec_find(gd, 0); if (!d) return 0;
    void (*reset)(void *) = opus_fn("_ZN2nn5codec16ResetOpusDecoderEPNS0_15OpusDecoderTypeE");
    if (d->m) pthread_mutex_lock(&d->m->lock);
    opus_dec_clear(d); reset(d->soft);
    if (d->m) pthread_mutex_unlock(&d->m->lock);
    return 1;
}
HLE_FORCE_BIG("_ZN2nn5codec36EnqueueOpusDataToHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEPmPKvm", "hwopus service; queued for ExecuteHardwareOpusDecoderDecoding", int, h_codec_HwOpusEnqueue,
          void *gd, size_t *consumed, const void *in, size_t in_size) {
    opus_dec *d = opus_dec_of(gd); opus_mgr *m = d->m;
    if (consumed) *consumed = 0;
    if (!m) return 0x3a6f;
    if (in_size < 8 || in_size > OPUS_MAX_PACKET) { LOG("[RED] codec: Opus packet of %zu bytes enqueued", in_size); return 0x3a6f; }
    opus_req *r = malloc(sizeof *r + (in_size > OPUS_MAX_PCM ? in_size : OPUS_MAX_PCM)); if (!r) die("Opus request malloc");
    r->next = NULL; r->n = in_size; r->samples = 0; memcpy(r->data, in, in_size);
    pthread_mutex_lock(&m->lock);
    if (m->io_used >= m->io_total) { pthread_mutex_unlock(&m->lock); free(r); return 0x3a6f; }
    m->io_used++; d->nwait++;
    if (d->wait_tail) d->wait_tail->next = r; else d->wait = r;
    d->wait_tail = r;
    pthread_mutex_unlock(&m->lock);
    if (consumed) *consumed = in_size;
    return 0;
}
HLE_FORCE_BIG("_ZN2nn5codec34ExecuteHardwareOpusDecoderDecodingEPNS0_30HardwareOpusDecoderManagerTypeE", "hwopus service; the software OpusDecoder decodes the waiting packets here",
          int, h_codec_HwOpusExecute, void *gm) {
    opus_mgr *m = opus_mgr_of(gm);
    int (*dec)(void *, size_t *, int *, int16_t *, size_t, const void *, size_t) = opus_fn("_ZN2nn5codec21DecodeOpusInterleavedEPNS0_15OpusDecoderTypeEPmPiPsmPKvm");
    int any = 0;
    pthread_mutex_lock(&m->lock);
    for (int i = 0; i < m->ndec; i++) {
        opus_dec *d = m->dec[i];
        while (d->wait) {
            opus_req *r = d->wait; d->wait = r->next; if (!d->wait) d->wait_tail = NULL; d->nwait--;
            uint8_t pkt[OPUS_MAX_PACKET]; size_t n = r->n, used = 0; int samples = 0; memcpy(pkt, r->data, n);
            int res = dec(d->soft, &used, &samples, (int16_t *)r->data, OPUS_MAX_PCM, pkt, n);
            if (res || samples <= 0) {
                static int nred; if (nred++ < 4) LOG("[RED] codec: software Opus decode of a %zu-byte packet failed (%#x), silence instead", n, res);
                samples = 960; memset(r->data, 0, (size_t)samples * d->ch * 2);
            }
            r->samples = samples; r->n = (size_t)samples * d->ch * 2; r->next = NULL;
            if (d->done_tail) d->done_tail->next = r; else d->done = r;
            d->done_tail = r; d->ndone++; any = 1;
        }
    }
    pthread_mutex_unlock(&m->lock);
    if (any) hle_signal_system_event_binding(hle_system_event_binding(m->event));
    return 0;
}
HLE_FORCE_BIG("_ZN2nn5codec48DequeuePcmInterleavedDataFromHardwareOpusDecoderEPNS0_23HardwareOpusDecoderTypeEPiPsm", "hwopus service; frames the software OpusDecoder decoded",
          int, h_codec_HwOpusDequeue, void *gd, int *samples, int16_t *out, size_t out_size) {
    opus_dec *d = opus_dec_of(gd); opus_mgr *m = d->m;
    if (samples) *samples = 0;
    if (!m) return 0x3a6f;
    pthread_mutex_lock(&m->lock);
    opus_req *r = d->done;
    if (!r) { pthread_mutex_unlock(&m->lock); return 0x3a6f; }
    if (r->n > out_size) { pthread_mutex_unlock(&m->lock); LOG("[RED] codec: a %zu-byte Opus frame for a %zu-byte buffer", r->n, out_size); return 0x3a6f; }
    d->done = r->next; if (!d->done) d->done_tail = NULL; d->ndone--; m->io_used--;
    pthread_mutex_unlock(&m->lock);
    memcpy(out, r->data, r->n); if (samples) *samples = r->samples;
    free(r);
    return 0;
}
static int opus_count(const void *gd, int which) {
    opus_dec *d = opus_dec_of(gd); if (!d->m) return 0;
    pthread_mutex_lock(&d->m->lock); int n = which == 0 ? d->nwait : which == 2 ? d->ndone : 0; pthread_mutex_unlock(&d->m->lock);
    return n;
}
HLE_FORCE("_ZN2nn5codec47GetHardwareOpusDecoderWaitingDecodeRequestCountEPKNS0_23HardwareOpusDecoderTypeE", "hwopus service; packets not yet decoded", int, h_codec_HwOpusWaiting, const void *gd) {
    return opus_count(gd, 0);
}
HLE_FORCE("_ZN2nn5codec49GetHardwareOpusDecoderExecutingDecodeRequestCountEPKNS0_23HardwareOpusDecoderTypeE", "hwopus service; Execute decodes synchronously, none run in the background",
          int, h_codec_HwOpusExecuting, const void *gd) {
    return opus_count(gd, 1);
}
HLE_FORCE("_ZN2nn5codec49GetHardwareOpusDecoderCompletedDecodeRequestCountEPKNS0_23HardwareOpusDecoderTypeE", "hwopus service; decoded frames not yet dequeued", int, h_codec_HwOpusCompleted, const void *gd) {
    return opus_count(gd, 2);
}
