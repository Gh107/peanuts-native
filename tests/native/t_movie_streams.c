// SPDX-License-Identifier: GPL-3.0-only
// A movie's packets as a game sends them, through hle_movie.c and hle_movie_av1.c as they are: the picture size SendInputBufferForDecode takes from a key frame, the Ogg pages
// stb_vorbis gets, with headers of any length, and what MediaCodec is configured with for an AV1 stream. No game data: small headers written here, and one SVT-AV1 made for a test
// picture. The video decoders are stand-ins that decode nothing. Built by tests/test_movie_streams.py, which leaves out the two color conversions (NEON).
#include <stdbool.h>
#include "engine/host/hle.h"
// the take-overs' trampolines are arm64 assembly and a section table: here they are plain functions
#undef HLE_FORCE
#undef HLE_FORCE_BIG
#define HLE_FORCE_BIG(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__) __attribute__((unused)); static ret cname(__VA_ARGS__)
#include "engine/host/hle_movie.c"
#include "engine/host/hle_movie_av1.c"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("wrong (line %d): ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

// ---- The host around the two files ----
struct dm_flags g_flag;
dm_game_profile_t g_profile;
__thread _Atomic int dm_host_work;
uint64_t now_ns(void) { return 1000000000ull; }
void *guest_sym(const char *n) { (void)n; return NULL; }
void *dm_bigstack_caller(void *ra) { return ra; }
void dm_host_lock(pthread_mutex_t *m) { pthread_mutex_lock(m); }
void dm_host_helper_qos(plat_qos_t q) { (void)q; }
void *dm_guest_thread_spawn(void (*fn)(void *), void *arg, int prio, size_t stack) { (void)fn, (void)arg, (void)prio, (void)stack; return NULL; }
uint64_t dm_guest_unmapped(uintptr_t p, size_t n) { (void)p, (void)n; return 1; }
int plat_mem_read(uint64_t at, void *out, size_t n) { (void)at, (void)out, (void)n; return -1; }
int plat_cond_timedwait_rel(pthread_cond_t *c, pthread_mutex_t *m, const struct timespec *t) { (void)c, (void)m, (void)t; return 0; }
void plat_thread_set_name(const char *n) { (void)n; }
int nvn_host_write_texture(const void *t, const void *s, int w, int h, size_t row, int *tw, int *th) { (void)t, (void)s, (void)w, (void)h, (void)row, (void)tw, (void)th; return -1; }
int nvn_host_signal_sync(void *s) { (void)s; return 0; }
int vka_swap_rb(void) { return 0; }
void md_nv12(const vpx_image_t *im, uint8_t *dst, int w, int h) { (void)im, (void)dst, (void)w, (void)h; }
void md_rgba(const vpx_image_t *im, uint8_t *dst, int w, int h) { (void)im, (void)dst, (void)w, (void)h; }

// ---- Decoders that decode nothing ----
vpx_codec_iface_t *vpx_codec_vp8_dx(void) { return NULL; }
vpx_codec_iface_t *vpx_codec_vp9_dx(void) { return NULL; }
vpx_codec_err_t vpx_codec_dec_init_ver(vpx_codec_ctx_t *c, vpx_codec_iface_t *i, const vpx_codec_dec_cfg_t *g, vpx_codec_flags_t f, int v) { (void)c, (void)i, (void)g, (void)f, (void)v; return VPX_CODEC_ERROR; }
vpx_codec_err_t vpx_codec_control_(vpx_codec_ctx_t *c, int id, ...) { (void)c, (void)id; return VPX_CODEC_ERROR; }
vpx_codec_err_t vpx_codec_decode(vpx_codec_ctx_t *c, const uint8_t *p, unsigned n, void *u, long d) { (void)c, (void)p, (void)n, (void)u, (void)d; return VPX_CODEC_ERROR; }
vpx_image_t *vpx_codec_get_frame(vpx_codec_ctx_t *c, vpx_codec_iter_t *i) { (void)c, (void)i; return NULL; }
vpx_codec_err_t vpx_codec_destroy(vpx_codec_ctx_t *c) { (void)c; return VPX_CODEC_OK; }
const char *vpx_codec_version_str(void) { return "none"; }
const char *vpx_codec_err_to_string(vpx_codec_err_t e) { (void)e; return "none"; }
const char *vpx_codec_error(const vpx_codec_ctx_t *c) { (void)c; return "none"; }
const char *vpx_codec_error_detail(const vpx_codec_ctx_t *c) { (void)c; return NULL; }
// the AVC one says whether its owner's dmu is held: Stop frees it on another thread
static struct { mdec_t *of; int sps, known, matrix, full, picture, open, unheld, cs; } avc;   // sps: what it is given holds a readable one; cs: the key when the last packet reached the decoder
static void avc_held(void) { if (!pthread_mutex_trylock(&avc.of->dmu)) { avc.unheld++; pthread_mutex_unlock(&avc.of->dmu); } }
mavc *mavc_new(void) { avc_held(); avc.open++; return (mavc *)&avc; }
void mavc_free(mavc *a) { (void)a; avc_held(); avc.open--; }
void mavc_drop(mavc *a) { (void)a; }
void mavc_set_rgba(mavc *a) { (void)a; }
void mavc_param_sets(mavc *a, const uint8_t *p, size_t n) { (void)a, (void)p, (void)n; avc_held(); avc.known = avc.sps; }
void mavc_avcc(mavc *a, const uint8_t *p, size_t n) { (void)a, (void)p, (void)n; }
int mavc_decode(mavc *a, const uint8_t *p, int n, int64_t t) { (void)a, (void)p, (void)n, (void)t; avc.cs = avc.of->cs; avc.known = avc.sps; return 0; }
int mavc_take(mavc *a, int f, uint8_t *d, int w, int h, int64_t *t) { (void)a, (void)f, (void)d, (void)w, (void)h, (void)t; return avc.picture; }
int mavc_queued(const mavc *a) { (void)a; return 0; }
int mavc_colour(const mavc *a, int *m, int *f) { (void)a; avc_held(); if (avc.known) *m = avc.matrix, *f = avc.full; return avc.known; }
const char *dav1d_version(void) { return "none"; }
void dav1d_default_settings(Dav1dSettings *s) { memset(s, 0, sizeof *s); }
int dav1d_open(Dav1dContext **c, const Dav1dSettings *s) { (void)c, (void)s; return -1; }
void dav1d_close(Dav1dContext **c) { (void)c; }
void dav1d_flush(Dav1dContext *c) { (void)c; }
uint8_t *dav1d_data_create(Dav1dData *d, size_t n) { (void)d, (void)n; return NULL; }
void dav1d_data_unref(Dav1dData *d) { (void)d; }
int dav1d_send_data(Dav1dContext *c, Dav1dData *d) { (void)c, (void)d; return -1; }
int dav1d_get_picture(Dav1dContext *c, Dav1dPicture *p) { (void)c, (void)p; return -1; }
void dav1d_picture_unref(Dav1dPicture *p) { (void)p; }

// ---- MediaCodec: keeps what it is configured with ----
static struct { int created, w, h; uint8_t csd[600]; size_t ncsd; uint8_t in[4096]; size_t nin; } mc;
AMediaCodec *AMediaCodec_createDecoderByType(const char *mime) { mc.created += !strcmp(mime, "video/av01"); return (AMediaCodec *)&mc; }
media_status_t AMediaCodec_configure(AMediaCodec *c, const AMediaFormat *f, void *s, void *k, uint32_t n) { (void)c, (void)f, (void)s, (void)k, (void)n; return AMEDIA_OK; }
media_status_t AMediaCodec_start(AMediaCodec *c) { (void)c; return AMEDIA_OK; }
media_status_t AMediaCodec_stop(AMediaCodec *c) { (void)c; return AMEDIA_OK; }
media_status_t AMediaCodec_delete(AMediaCodec *c) { (void)c; return AMEDIA_OK; }
media_status_t AMediaCodec_flush(AMediaCodec *c) { (void)c; return AMEDIA_OK; }
media_status_t AMediaCodec_getName(AMediaCodec *c, char **n) { (void)c; *n = "c2.test.av1"; return AMEDIA_OK; }
void AMediaCodec_releaseName(AMediaCodec *c, char *n) { (void)c, (void)n; }
ssize_t AMediaCodec_dequeueInputBuffer(AMediaCodec *c, int64_t t) { (void)c, (void)t; return 0; }
uint8_t *AMediaCodec_getInputBuffer(AMediaCodec *c, size_t i, size_t *n) { (void)c, (void)i; *n = sizeof mc.in; return mc.in; }
media_status_t AMediaCodec_queueInputBuffer(AMediaCodec *c, size_t i, off_t o, size_t n, uint64_t t, uint32_t f) { (void)c, (void)i, (void)o, (void)t, (void)f; mc.nin = n; return AMEDIA_OK; }
ssize_t AMediaCodec_dequeueOutputBuffer(AMediaCodec *c, AMediaCodecBufferInfo *b, int64_t t) { (void)c, (void)b, (void)t; return AMEDIACODEC_INFO_TRY_AGAIN_LATER; }
uint8_t *AMediaCodec_getOutputBuffer(AMediaCodec *c, size_t i, size_t *n) { (void)c, (void)i, (void)n; return NULL; }
media_status_t AMediaCodec_releaseOutputBuffer(AMediaCodec *c, size_t i, bool r) { (void)c, (void)i, (void)r; return AMEDIA_OK; }
AMediaFormat *AMediaCodec_getOutputFormat(AMediaCodec *c) { (void)c; return NULL; }
AMediaFormat *AMediaFormat_new(void) { return (AMediaFormat *)&mc; }
media_status_t AMediaFormat_delete(AMediaFormat *f) { (void)f; return AMEDIA_OK; }
void AMediaFormat_setString(AMediaFormat *f, const char *k, const char *v) { (void)f, (void)k, (void)v; }
void AMediaFormat_setInt32(AMediaFormat *f, const char *k, int32_t v) {
    (void)f;
    if (!strcmp(k, AMEDIAFORMAT_KEY_WIDTH)) mc.w = v;
    if (!strcmp(k, AMEDIAFORMAT_KEY_HEIGHT)) mc.h = v;
}
void AMediaFormat_setBuffer(AMediaFormat *f, const char *k, const void *d, size_t n) {
    (void)f;
    CHECK(!strcmp(k, "csd-0") && n <= sizeof mc.csd, "%s of %zu bytes", k, n);
    memcpy(mc.csd, d, n);
    mc.ncsd = n;
}
bool AMediaFormat_getInt32(AMediaFormat *f, const char *k, int32_t *v) { (void)f, (void)k, (void)v; return false; }
bool AMediaFormat_getRect(AMediaFormat *f, const char *k, int32_t *l, int32_t *t, int32_t *r, int32_t *b) { (void)f, (void)k, (void)l, (void)t, (void)r, (void)b; return false; }

// ---- Picture sizes ----
static void sent(const char *what, int type, const uint8_t *packet, int n, int w, int h) {   // the first packet of a stream, at the end of its input buffer
    mdec_t d = { .type = type, .fmt = MD_FMT_NV12, .nout = 0, .started = 1 };   // no output slots: the packet stays queued
    pthread_mutex_init(&d.mu, NULL);
    pthread_mutex_init(&d.dmu, NULL);
    d.in[0] = malloc(3 + (size_t)n);
    memcpy(d.in[0] + 3, packet, (size_t)n);
    d.inown[0] = 1;
    void *self[2] = { NULL, &d };
    int r = h_movie_SendIn(self, 0, 3, n, 0, 0);
    CHECK(!r && d.npend == 1 && d.w == w && d.h == h, "%s: %#x, %dx%d", what, r, d.w, d.h);
    free(d.in[0]);
}
static void sizes(void) {
    static const uint8_t vp9[] = { 0x82, 0x49, 0x83, 0x42, 0x00, 0x04, 0xf0, 0x02, 0xcf, 0x00 };   // profile 0, 80x45
    static const uint8_t vp8[] = { 0xf0, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xb4, 0x00 };
    sent("a VP9 key frame", MD_TYPE_VP9, vp9, sizeof vp9, 80, 45);
    sent("a VP8 key frame", MD_TYPE_VP8, vp8, sizeof vp8, 320, 180);
    for (int n = 1; n < 9; n++) sent("a VP9 key frame cut short", MD_TYPE_VP9, vp9, n, 1920, 1080);   // as with any stream that gives no size
    for (int n = 1; n < 10; n++) sent("a VP8 key frame cut short", MD_TYPE_VP8, vp8, n, 1920, 1080);
}

// ---- The colour space of an H.264 stream ----
static int colorspace, has_sets;
static void set_i32(void *md, const char *k, int v) { (void)md; if (!strcmp(k, "nv12-colorspace")) colorspace = v; }
static void set_rect(void *md, const char *k, int l, int t, int r, int b) { (void)md, (void)k, (void)l, (void)t, (void)r, (void)b; }
static int find_i32(const void *md, const char *k, int *v) { (void)md, (void)k, (void)v; return 0; }
static int find_buf(const void *md, const char *k, void **b) { (void)md; *b = &has_sets; return has_sets && !strcmp(k, "csd-0"); }
static void *data(const void *b) { return (void *)b; }
static size_t size(const void *b) { (void)b; return 1; }
static int says(void **self) { colorspace = -1; h_movie_OutFmt(self, self); return colorspace; }
static void packet(mdec_t *d, int sps, int matrix, int full, int picture) {   // as md_pump: one packet, holding dmu
    avc.sps = sps; avc.matrix = matrix; avc.full = full; avc.picture = picture;
    pthread_mutex_lock(&d->dmu); md_avc(d, (const uint8_t *)"", 1, 0, 0); pthread_mutex_unlock(&d->dmu);
}
static void colours(void) {
    G.set_i32 = set_i32; G.set_rect = set_rect; G.find_i32 = find_i32; G.find_buf = find_buf; G.data = data; G.size = size;
    mdec_t d = { .type = MD_TYPE_AVC, .fmt = MD_FMT_NV12, .w = 16, .h = 16 };
    pthread_mutex_init(&d.mu, NULL); pthread_mutex_init(&d.dmu, NULL);
    void *self[2] = { NULL, &d };
    avc.of = &d; avc.sps = avc.matrix = avc.full = 1;
    CHECK(says(self) == 1, "no decoder yet: %d", colorspace);
    has_sets = 1; h_movie_Configure(self, self);
    CHECK(says(self) == 4, "the SPS Configure brings, before any packet: %d", colorspace);
    has_sets = avc.known = 0; h_movie_Configure(self, self);
    CHECK(says(self) == 1, "a new stream without one: %d", colorspace);
    packet(&d, 1, 1, 0, 0); CHECK(says(self) == 3 && avc.cs == 3, "an SPS in the first packet, before it is decoded: %d, then %d", avc.cs, colorspace);
    packet(&d, 1, 2, 1, 0); CHECK(says(self) == 3, "the next SPS waits for a picture: %d", colorspace);
    packet(&d, 1, 2, 1, 1); CHECK(says(self) == 5, "and comes with it: %d", colorspace);
    packet(&d, 0, 0, 0, 1); CHECK(says(self) == 1, "an SPS that cannot be read: %d", colorspace);
    pthread_mutex_lock(&d.dmu); md_close(&d); pthread_mutex_unlock(&d.dmu);
    CHECK(says(self) == 1 && !avc.open && !avc.unheld, "after Stop: %d, %d open, %d calls without dmu", colorspace, avc.open, avc.unheld);
    free(d.out[0].frm);
}

// ---- Vorbis: one channel, both block sizes 64, an all-zero residue ----
typedef struct { uint8_t data[256]; int bits; } vpkt;
static void put(vpkt *p, uint32_t v, int n) {   // the lowest bit first
    for (int i = 0; i < n; i++, p->bits++) p->data[p->bits / 8] |= (uint8_t)((v >> i & 1) << (p->bits % 8));
}
static void puts_of(vpkt *p, const uint32_t (*f)[2], size_t n) { for (size_t i = 0; i < n; i++) put(p, f[i][0], (int)f[i][1]); }
#define PUT(p, ...) do { static const uint32_t f_[][2] = { __VA_ARGS__ }; puts_of(p, f_, sizeof f_ / sizeof *f_); } while (0)
static void head(vpkt *p, int type) {
    put(p, (uint32_t)type, 8);
    for (int i = 0; i < 6; i++) put(p, (uint8_t)"vorbis"[i], 8);
}
static int size_of(const vpkt *p) { return (p->bits + 7) / 8; }
static void vorbis(void) {
    static vpkt id, setup, audio;
    head(&id, 1);
    PUT(&id, {0, 32}, {1, 8}, {48000, 32}, {0, 32}, {0, 32}, {0, 32}, {0x66, 8}, {1, 8});
    head(&setup, 5);
    PUT(&setup, {1, 8}, {0x564342, 24}, {1, 16}, {1, 24}, {0, 7}, {0, 4},                                    // two codebooks of one entry, the second a vector
        {0x564342, 24}, {1, 16}, {1, 24}, {0, 7}, {1, 4}, {788u << 21 | 1, 32}, {0, 32}, {0, 4}, {0, 1}, {0, 1},
        {0, 6}, {0, 16}, {0, 6}, {1, 16}, {0, 5}, {0, 2}, {5, 4}, {0, 6},                                    // a time configuration, floor 1 without partitions
        {0, 16}, {0, 24}, {32, 24}, {31, 24}, {0, 6}, {0, 8}, {1, 3}, {0, 1}, {1, 8},                // residue 0
        {0, 6}, {0, 16}, {0, 1}, {0, 1}, {0, 2}, {0, 8}, {0, 8}, {0, 8}, {0, 6}, {0, 1}, {0, 16}, {0, 16}, {0, 8}, {1, 1});   // a mapping, a mode
    PUT(&audio, {0, 1}, {1, 1}, {255, 8}, {255, 8}, {0, 1}, {0, 32});

    static mdec_t d = { .type = MD_TYPE_VORBIS, .nout = MD_NOUT, .started = 1 };
    d.vhdr[0] = id.data;
    d.vhdr_n[0] = size_of(&id);
    d.vhdr[1] = setup.data;
    d.vhdr_n[1] = size_of(&setup);
    CHECK(!md_vorbis(&d, audio.data, size_of(&audio), 0) && d.vb && d.rate == 48000 && d.ch == 1, "the first packet opens the decoder: %p, %d Hz, %d channels", (void *)d.vb, d.rate, d.ch);
    for (int i = 0; i < 4; i++) CHECK(md_vorbis(&d, audio.data, size_of(&audio), 0) && d.out[0].bytes == 32 * sizeof(int16_t), "packet %d gives 32 samples: %zu bytes", i, d.out[0].bytes);
    CHECK(d.ogg_seq == 8 && d.ogg_gran == 4 * 32, "three header pages and five of sound: %u, %lld samples", d.ogg_seq, (long long)d.ogg_gran);
    uint8_t *big = calloc(1, 65025);
    CHECK(!md_vorbis(&d, big, 65025, 0) && d.ogg_seq == 8, "a packet that fits no page is left out");
    md_vorbis(&d, big, 65024, 0);
    CHECK(d.ogg_seq == 9, "the longest one that does goes in: page %u", d.ogg_seq);
    free(big);
    md_close(&d);

    // Headers longer than a page: refused as before when they are a little longer, and with nothing written past the pages' buffer when they are much longer
    static const int lengths[] = { 65024, 65025, 194564, 194565, 200000, 4 << 20 };
    for (size_t i = 0; i < sizeof lengths / sizeof *lengths; i++) for (int k = 0; k < 2; k++) {
        mdec_t e = { .type = MD_TYPE_VORBIS, .nout = MD_NOUT, .started = 1 };
        uint8_t *lng = calloc(1, (size_t)lengths[i]);
        memcpy(lng, k ? setup.data : id.data, sizeof setup.data);
        e.vhdr[k] = lng;
        e.vhdr_n[k] = lengths[i];
        e.vhdr[!k] = k ? id.data : setup.data;
        e.vhdr_n[!k] = size_of(k ? &id : &setup);
        int r = md_vorbis(&e, audio.data, size_of(&audio), 0);
        if (lengths[i] > 65024) CHECK(!r && !e.vb && e.red_vb == 1, "header %d of %d bytes: %d", k, lengths[i], r);
        md_close(&e);
        free(lng);
    }
}

// ---- AV1 ----
static void av1(void) {
    static const uint8_t delimiter[] = { 0x12, 0 };
    static const uint8_t unit[] = { 0x12, 0, 0x0a, 0x0c, 0, 0, 0, 0x62, 0xea, 0x7f, 0xec, 0xf8, 0xd5, 0xf3, 0, 0x80, 0x32, 3, 1, 2, 3 };   // SVT-AV1's header of a 2560x1440 stream
    static const uint8_t record[] = { 0x81, 0x0c, 0x0c, 0, 0x0a, 0x0c, 0, 0, 0, 0x62, 0xea, 0x7f, 0xec, 0xf8, 0xd5, 0xf3, 0, 0x80 };
    mav1_picture p;
    mav1 *a = mav1_new();
    CHECK(!mav1_decode(a, delimiter, sizeof delimiter, &p) && !mc.created, "no decoder before a sequence header");
    CHECK(!mav1_decode(a, unit, sizeof unit, &p) && mc.created == 1, "a sequence header opens one");
    CHECK(mc.w == 2560 && mc.h == 1440, "it is told the size: %dx%d", mc.w, mc.h);
    CHECK(mc.ncsd == sizeof record && !memcmp(mc.csd, record, sizeof record), "and the av1C record: %zu bytes", mc.ncsd);
    CHECK(mc.nin == sizeof unit && !memcmp(mc.in, unit, sizeof unit), "the unit goes in whole: %zu bytes", mc.nin);
    CHECK(a->keep.n == 1 && !a->keep.lost, "a unit with a sequence header starts what is kept");
    mav1_decode(a, unit, sizeof unit, &p);
    CHECK(mc.created == 1 && a->keep.n == 1, "the same header again: the same decoder, %d opened, %d kept", mc.created, a->keep.n);
    mav1_free(a);
    a = mav1_new();
    static const uint8_t cut[] = { 0x0a, 4, 0, 0, 0, 0x62 };   // a whole OBU of a header that ends early
    mav1_decode(a, cut, sizeof cut, &p);
    CHECK(mc.created == 1 && a->soft && a->red, "a header that cannot be read goes to dav1d, %d opened", mc.created);
    mav1_free(a);
}

int main(void) {
    sizes();
    colours();
    vorbis();
    av1();
    printf("movie streams: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
