// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/opus.rs against the C it was ported from (old_opus.h): random calls of every hook, over a stand-in for the sdk's software decoders and for a libopus
// of the game's own that trace each call, with the state they are given; the lines of the log, DM_OPUS_DUMP's file, the ends by abort, and a manager used by three threads. The
// new hooks are taken from the table the loader reads. Built and run by tests/test_opus_old_c.py.
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdbool.h>
#include "same_trace.h"
#include "pn_engine_config.h"

// ---------- The host's side ----------
typedef struct { const char *name; void *fn; const char *why; } hle_force_ent;
typedef struct { char name[16]; } module_t;
#define LOG(fmt, ...) ((void)fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__))
#define die(...) do { LOG("FATAL " __VA_ARGS__); abort(); } while (0)
#define pn_env_get pn_rt_env_get
static const void *om_k[256]; static void *om_v[256];   // the object table, for the old C
#define objmap_get old_objmap_get
#define objmap_put old_objmap_put
#define objmap_del old_objmap_del
static void *objmap_get(const void *k) { for (int i = 0; i < 256; i++) if (om_k[i] == k) return om_v[i]; return NULL; }
static void objmap_put(const void *k, void *v) { for (int i = 0; i < 256; i++) if (!om_k[i]) { om_k[i] = k; om_v[i] = v; return; } abort(); }
static void *objmap_del(const void *k) { for (int i = 0; i < 256; i++) if (om_k[i] == k) { om_k[i] = NULL; return om_v[i]; } return NULL; }
static int quiet, managing; static _Atomic int signals;
#define CALL(...) do { if (!quiet) TRACE(__VA_ARGS__); } while (0)
void hle_bind_system_event(void *ev, int autoclear) { *(uint64_t *)ev = 77; CALL("<bind %d>", autoclear); }
uint64_t hle_system_event_binding(void *ev) { return *(uint64_t *)ev; }
int hle_signal_system_event_binding(uint64_t binding) { signals++; CALL("<signal %d>", (int)binding); return 1; }

// ---------- The decoders ----------
// A state: whose it is, its number, and what it was initialized with. A call on anything else shows in the trace
typedef struct { char kind; int number, rate, ch; void *work; size_t size; } state;
static _Atomic int numbers; static uint8_t works[8][0x400];
static const char *lacking;   // a function the sdk does not have
static uint64_t mix(uint64_t h, uint64_t v) { return (h ^ v) * 1099511628211ull; }
static uint64_t hash(const void *p, size_t n) { uint64_t h = 14695981039346656037ull; for (size_t i = 0; i < n; i++) h = mix(h, ((const uint8_t *)p)[i]); return h; }
static int start(char kind, void *st, int rate, int ch, void *work, size_t size) {
    state *s = st; int game = work && (uintptr_t)work - (uintptr_t)works < sizeof works;
    CALL("<%c init %c%d %d %d %s%d %zu %d>", kind, s->kind ? s->kind : '-', s->number, rate, ch, !work ? "none" : game ? "game" : "own", game ? (int)(((uint8_t *)work - works[0]) / 0x400) : 0, size,
        (int)((uintptr_t)st % 16));
    if (work && !game) for (size_t i = 0; i < size; i++) if (((uint8_t *)work)[i]) { CALL("<not zero>"); break; }
    *s = (state){kind, ++numbers, rate, ch, work, size};
    if (work) memset(work, 0x5a, size);
    return rate > 48000 || ch > 2 ? 8 : 0;
}
static int answer(char kind, const char *what, const void *st, int value) { const state *s = st; CALL("<%c %s %c%d>", kind, what, s->kind, s->number); return value; }
static uint64_t heard(char kind, const void *st, const void *in, size_t n) { const state *s = st; uint64_t h = mix(hash(in, n), (uint64_t)s->number); CALL("<%c decode %c%d %zu %016llx>", kind, s->kind, s->number, n, (unsigned long long)h); return h; }
static int decode(char kind, void *st, size_t *used, int *samples, int16_t *out, size_t out_size, const void *in, size_t n) {
    static const int lengths[] = {120, 240, 480, 960, 1920, 2880, 0, -1};
    if (!in) { CALL("<no packet>"); return 6; }
    uint64_t h = heard(kind, st, in, n); int len = lengths[h >> 20 & 7]; if (kind != 'P' && len < 0 && !managing) len = 0;   // the dump of the old C believes the sdk
    int values = len * ((state *)st)->ch;
    CALL("<room %zu>", out_size);
    if ((h >> 30 & 7) == 0) return 4;
    if (len > 0 && out_size < (size_t)values * 2) return 5;
    for (int i = 0; i < values; i++) out[i] = (int16_t)(h >> (i & 31));
    if (used) *used = n;
    if (samples) *samples = len;
    return 0;
}
static void s_ctor(void *o) { CALL("<S ctor>"); memset(o, 1, 0x30); }
static size_t s_wsize(int rate, int ch) { CALL("<S size>"); return (size_t)(rate / 1000 + ch * 7); }   // no multiple of 16
static int s_init(void *st, int rate, int ch, void *work, size_t size) { return start('S', st, rate, ch, work, size); }
static void s_fini(void *st) { answer('S', "fini", st, 0); }
static void s_reset(void *st) { answer('S', "reset", st, 0); }
static int s_rate(const void *st) { return answer('S', "rate", st, ((const state *)st)->rate); }
static int s_ch(const void *st) { return answer('S', "ch", st, ((const state *)st)->ch); }
static int decode_s(void *st, size_t *used, int *samples, int16_t *out, size_t room, const void *in, size_t n) { return decode('S', st, used, samples, out, room, in, n); }
static int echoes;   // the thread test's decoder gives the packet's number back
static int echo(void *st, size_t *used, int *samples, int16_t *out, size_t room, const void *in, size_t n) { (void)st; (void)room; memcpy(out, (const uint8_t *)in + 8, 4); *used = n; *samples = 120; return 0; }
static int s_decode(void *st, size_t *used, int *samples, int16_t *out, size_t room, const void *in, size_t n) { return (echoes ? echo : decode_s)(st, used, samples, out, room, in, n); }
static void m_ctor(void *o) { CALL("<M ctor>"); memset(o, 2, 0x38); }
static size_t m_wsize(int rate, int ch, int streams, int stereo) { CALL("<M size %d %d>", streams, stereo); return (size_t)(rate / 1000 + ch); }
static int m_init(void *st, int rate, int ch, int streams, int stereo, const uint8_t *map, void *work, size_t size) { CALL("<M streams %d %d %d>", streams, stereo, map[1]); return start('M', st, rate, ch, work, size); }
static void m_fini(void *st) { answer('M', "fini", st, 0); }
static void m_reset(void *st) { answer('M', "reset", st, 0); }
static int m_rate(const void *st) { return answer('M', "rate", st, 1); }
static int m_ch(const void *st) { return answer('M', "ch", st, 2); }
static int m_total(const void *st) { return answer('M', "total", st, 3); }
static int m_stereo(const void *st) { return answer('M', "stereo", st, 4); }
static int m_decode(void *st, size_t *used, int *samples, int16_t *out, size_t room, const void *in, size_t n) { return decode('M', st, used, samples, out, room, in, n); }
// libopus under its plain names, in the module `plain` names
static const char *plain;
static int p_size(int ch) { return ch == 1 || ch == 2 ? 100 : ch == 3 ? 0 : -1; }
static int p_init(void *st, int32_t rate, int ch) { return start('P', st, rate, ch, NULL, 0) ? -1 : 0; }
static int p_dec(void *st, const uint8_t *in, int32_t n, int16_t *out, int frame, int fec) {
    size_t used = 0; int got = 0, r = decode('P', st, &used, &got, out, (size_t)frame * 2 * (size_t)((state *)st)->ch, in, (size_t)n); CALL("<frame %d %d>", frame, fec); return r ? -r : got;
}
static int p_ctl(void *st, int request, ...) { CALL("<request %d>", request); return answer('P', "ctl", st, 0); }
static const struct { const char *name; void *f; } symbols[] = {
    {"_ZN2nn5codec11OpusDecoderC1Ev", s_ctor}, {"_ZN2nn5codec28GetOpusDecoderWorkBufferSizeEii", s_wsize}, {"_ZN2nn5codec21InitializeOpusDecoderEPNS0_15OpusDecoderTypeEiiPvm", s_init},
    {"_ZN2nn5codec19FinalizeOpusDecoderEPNS0_15OpusDecoderTypeE", s_fini}, {"_ZN2nn5codec16ResetOpusDecoderEPNS0_15OpusDecoderTypeE", s_reset},
    {"_ZN2nn5codec24GetOpusDecoderSampleRateEPKNS0_15OpusDecoderTypeE", s_rate}, {"_ZN2nn5codec26GetOpusDecoderChannelCountEPKNS0_15OpusDecoderTypeE", s_ch},
    {"_ZN2nn5codec21DecodeOpusInterleavedEPNS0_15OpusDecoderTypeEPmPiPsmPKvm", s_decode},
    {"_ZN2nn5codec22OpusMultiStreamDecoderC1Ev", m_ctor}, {"_ZN2nn5codec39GetOpusMultiStreamDecoderWorkBufferSizeEiiii", m_wsize},
    {"_ZN2nn5codec32InitializeOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeEiiiiPKhPvm", m_init}, {"_ZN2nn5codec30FinalizeOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeE", m_fini},
    {"_ZN2nn5codec27ResetOpusMultiStreamDecoderEPNS0_26OpusMultiStreamDecoderTypeE", m_reset}, {"_ZN2nn5codec35GetOpusMultiStreamDecoderSampleRateEPKNS0_26OpusMultiStreamDecoderTypeE", m_rate},
    {"_ZN2nn5codec37GetOpusMultiStreamDecoderChannelCountEPKNS0_26OpusMultiStreamDecoderTypeE", m_ch}, {"_ZN2nn5codec41GetOpusMultiStreamDecoderTotalStreamCountEPKNS0_26OpusMultiStreamDecoderTypeE", m_total},
    {"_ZN2nn5codec42GetOpusMultiStreamDecoderStereoStreamCountEPKNS0_26OpusMultiStreamDecoderTypeE", m_stereo},
    {"_ZN2nn5codec32DecodeOpusMultiStreamInterleavedEPNS0_26OpusMultiStreamDecoderTypeEPmPiPsmPKvm", m_decode},
    {"opus_decoder_get_size", p_size}, {"opus_decoder_init", p_init}, {"opus_decode", p_dec}, {"opus_decoder_ctl", p_ctl}};
void *guest_sym(const char *name) {
    if (lacking && !strcmp(name, lacking)) return NULL;
    for (size_t i = 0; i < sizeof symbols / sizeof *symbols; i++) if (!strcmp(symbols[i].name, name)) return *name == 'o' && !plain ? NULL : symbols[i].f;
    return NULL;
}
module_t *module_of(const void *f) { static module_t m; (void)f; snprintf(m.name, sizeof m.name, "%s", plain); return &m; }

// ---------- Both sides ----------
static hle_force_ent old_force[64]; static int old_count;
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__); \
    __attribute__((constructor)) static void enter_##cname(void) { old_force[old_count++] = (hle_force_ent){mangled, (void *)cname, why}; } static ret cname(__VA_ARGS__)
#define HLE_FORCE_BIG HLE_FORCE
#define opus_count old_opus_count
#include "old_opus.h"
extern const hle_force_ent pn_opus_force[];
enum { HOOKS = 33 };
static int is_rust;
static void *hook(const char *name) {
    const hle_force_ent *t = is_rust ? pn_opus_force : old_force; void *hit = NULL;
    for (int i = 0; i < HOOKS; i++) if (!strcmp(t[i].name, name)) { if (hit) die("%s twice", name); hit = t[i].fn; }
    if (!hit) die("%s is not registered", name);
    return hit;
}
static struct {
    void (*ctor)(void *, int); size_t (*wsize)(int, int, int), (*wsize2)(int, int); int (*init)(void *, int, int, void *, size_t, int); void (*fini)(void *), (*class_fini)(void *);
    int (*rate)(const void *), (*ch)(const void *); void (*reset)(void *); int (*decode)(void *, size_t *, int *, int16_t *, size_t, const void *, size_t);
} one;
static struct {
    void (*ctor)(void *, int); size_t (*wsize)(int, int, int, int), (*wsize5)(int, int, int, int, int); int (*init)(void *, int, int, int, int, const uint8_t *, void *, size_t, int); void (*fini)(void *);
    int (*get[4])(const void *); void (*reset)(void *); int (*decode)(void *, size_t *, int *, int16_t *, size_t, const void *, size_t); int64_t (*time)(const void *);
} multi;
static struct {
    size_t (*wsize)(int, int, int64_t, int, int); int (*init)(void *, void *, int, int, int64_t, int, int, void *, size_t); void (*fini)(void *); int (*free_io)(const void *);
    int (*dec_init)(void *, int, int, int64_t, void *), (*enqueue)(void *, size_t *, const void *, size_t), (*execute)(void *), (*dequeue)(void *, int *, int16_t *, size_t), (*count[3])(const void *);
} mgr;
#define TAKE(to, name) (to) = (__typeof__(to))hook("_ZN2nn5codec" name)
#define HW "PNS0_23HardwareOpusDecoderTypeE"
#define MS "PNS0_34HardwareOpusMultiStreamDecoderTypeE"
#define MGR "PNS0_30HardwareOpusDecoderManagerTypeE"
#define KHW "PKNS0_23HardwareOpusDecoderTypeE"
#define KMS "PKNS0_34HardwareOpusMultiStreamDecoderTypeE"
typedef struct { const char *plain, *sdk, *lacking, *dump; int way; } setup;
static void begin(int rust, const setup *s) {
    is_rust = rust; plain = s->plain; lacking = s->lacking;
    unsetenv("DM_OPUS_SDK"); unsetenv("DM_OPUS_DUMP");
    if (s->sdk) setenv("DM_OPUS_SDK", s->sdk, 1);
    if (s->dump) { char path[4200]; snprintf(path, sizeof path, "%s.%d", s->dump, rust); setenv("DM_OPUS_DUMP", path, 1); }
    TAKE(one.ctor, "19HardwareOpusDecoderC1Ei"); TAKE(one.wsize, "36GetHardwareOpusDecoderWorkBufferSizeEiii"); TAKE(one.wsize2, "36GetHardwareOpusDecoderWorkBufferSizeEii");
    TAKE(one.init, "29InitializeHardwareOpusDecoderE" HW "iiPvmi"); TAKE(one.fini, "27FinalizeHardwareOpusDecoderE" HW); TAKE(one.class_fini, "19HardwareOpusDecoder8FinalizeEv");
    TAKE(one.rate, "32GetHardwareOpusDecoderSampleRateE" KHW); TAKE(one.ch, "34GetHardwareOpusDecoderChannelCountE" KHW); TAKE(one.reset, "24ResetHardwareOpusDecoderE" HW);
    TAKE(one.decode, "33DecodeOpusInterleavedWithHardwareE" HW "PmPiPsmPKvm");
    TAKE(multi.ctor, "30HardwareOpusMultiStreamDecoderC1Ei"); TAKE(multi.wsize, "47GetHardwareOpusMultiStreamDecoderWorkBufferSizeEiiii");
    TAKE(multi.wsize5, "47GetHardwareOpusMultiStreamDecoderWorkBufferSizeEiiiii"); TAKE(multi.init, "40InitializeHardwareOpusMultiStreamDecoderE" MS "iiiiPKhPvmi");
    TAKE(multi.fini, "38FinalizeHardwareOpusMultiStreamDecoderE" MS); TAKE(multi.get[0], "43GetHardwareOpusMultiStreamDecoderSampleRateE" KMS);
    TAKE(multi.get[1], "45GetHardwareOpusMultiStreamDecoderChannelCountE" KMS); TAKE(multi.get[2], "49GetHardwareOpusMultiStreamDecoderTotalStreamCountE" KMS);
    TAKE(multi.get[3], "50GetHardwareOpusMultiStreamDecoderStereoStreamCountE" KMS); TAKE(multi.reset, "35ResetHardwareOpusMultiStreamDecoderE" MS);
    TAKE(multi.decode, "44DecodeOpusMultiStreamInterleavedWithHardwareE" MS "PmPiPsmPKvm"); TAKE(multi.time, "47GetHardwareOpusMultiStreamDecoderProcessingTimeE" KMS);
    TAKE(mgr.wsize, "43GetHardwareOpusDecoderManagerWorkBufferSizeEiiNS_8TimeSpanEii"); TAKE(mgr.init, "36InitializeHardwareOpusDecoderManagerE" MGR "PNS_2os15SystemEventTypeEiiNS_8TimeSpanEiiPvm");
    TAKE(mgr.fini, "34FinalizeHardwareOpusDecoderManagerE" MGR); TAKE(mgr.free_io, "46GetHardwareOpusDecoderManagerFreeIoBufferCountEPKNS0_30HardwareOpusDecoderManagerTypeE");
    TAKE(mgr.dec_init, "29InitializeHardwareOpusDecoderE" HW "iiNS_8TimeSpanE" MGR); TAKE(mgr.enqueue, "36EnqueueOpusDataToHardwareOpusDecoderE" HW "PmPKvm");
    TAKE(mgr.execute, "34ExecuteHardwareOpusDecoderDecodingE" MGR); TAKE(mgr.dequeue, "48DequeuePcmInterleavedDataFromHardwareOpusDecoderE" HW "PiPsm");
    TAKE(mgr.count[0], "47GetHardwareOpusDecoderWaitingDecodeRequestCountE" KHW); TAKE(mgr.count[1], "49GetHardwareOpusDecoderExecutingDecodeRequestCountE" KHW);
    TAKE(mgr.count[2], "49GetHardwareOpusDecoderCompletedDecodeRequestCountE" KHW);
}

// ---------- The scripts ----------
#define R(n) ((int)(rnd() % (unsigned)(n)))
#define PICK(list) (list)[R(sizeof(list) / sizeof *(list))]
enum { MAX_PACKET = 0x1800, MAX_PCM = 960 * 2 * 2 * 3 };
static const int rates[] = {48000, 48000, 24000, 48000, 44100, 96000}, channels[] = {1, 2, 2, 2, 3, 4};
static uint8_t hw[8][0x40], packet[MAX_PACKET + 1]; static int16_t pcm[MAX_PCM / 2 + 1];
static size_t next_packet(void) {   // mostly a header that is right, then the payload
    size_t n = R(20) ? 8 + (size_t)R(120) : (size_t)R(12);
    for (size_t i = 0; i < n; i++) packet[i] = (uint8_t)rnd();
    if (n >= 8 && R(8)) { uint32_t size = R(4) ? (uint32_t)n - 8 : (uint32_t)R(130); packet[0] = packet[1] = 0; packet[2] = (uint8_t)(size >> 8); packet[3] = (uint8_t)size; }
    return n;
}
static void decode_one(int (*f)(void *, size_t *, int *, int16_t *, size_t, const void *, size_t), void *object) {
    static const size_t rooms[] = {0, 1, 479, 480, 1920, 3840, MAX_PCM};
    size_t n = next_packet(), used = 12345, room = R(3) ? MAX_PCM : PICK(rooms); int samples = -12345, no = R(40);
    uint8_t *exact = malloc(n + 1); memcpy(exact + 1, packet, n);   // at any address
    memset(pcm, 0x77, sizeof pcm);
    int r = f(object, no == 0 ? NULL : &used, no == 1 ? NULL : &samples, pcm, room, no == 2 ? NULL : exact + 1, n);
    TRACE("decode %d %zu %d %016llx\n", r, used, samples, (unsigned long long)hash(pcm, sizeof pcm)); free(exact);
}
static void c_interface(int rust, const void *arg) {
    const setup *s = arg; begin(rust, s);
    // Invalid pointers are outside the old C implementation's contract.
    if (rust) {
        one.ctor(NULL, 0);
        multi.ctor(NULL, 0);
        one.class_fini(NULL);
        if (!one.init(NULL, 48000, 2, works[0], sizeof works[0], 0) ||
            !one.decode(hw[0], NULL, NULL, NULL, sizeof pcm, packet, 8) ||
            !multi.decode(hw[0], NULL, NULL, NULL, sizeof pcm, packet, 8)) _exit(3);
    }
    int state_of[8] = {0};   // 0 none, 1 single, 2 multi-stream
    TRACE("%zu %zu %zu %zu %zu %lld\n", one.wsize(48000, 2, 1), one.wsize2(24000, 1), multi.wsize(48000, 6, 4, 2), multi.wsize5(48000, 6, 4, 2, 9), mgr.wsize(1, 2, 3, 4, 5), (long long)multi.time(hw));
    memset(hw, 0, sizeof hw); one.ctor(hw[0], 3); multi.ctor(hw[1], 3); TRACE("%016llx\n", (unsigned long long)hash(hw, sizeof hw));
    int libopus = s->plain && !strcmp(s->plain, "main") && !(s->sdk && atoi(s->sdk)) && !(s->lacking && *s->lacking == 'o');
    static const uint8_t map[4] = {5, 6, 7, 8};
    for (int step = 0; step < 6000; step++) {
        int k = R(8), was = state_of[k], what = R(20); void *o = hw[k];
        if (!was) {
            if (what < 14 || libopus) {
                int r = one.init(o, PICK(rates), PICK(channels), works[k], sizeof works[k], R(3)); TRACE("init %d\n", r);
                state_of[k] = libopus && r ? 0 : 1;
                if (!state_of[k]) { one.reset(o); TRACE("%d %d\n", one.rate(o), one.ch(o)); decode_one(one.decode, o); }   // one that failed still answers
            } else if (what < 18) { TRACE("init %d\n", multi.init(o, PICK(rates), PICK(channels), R(5), R(3), map, works[k], 0x100, 1)); state_of[k] = 2; }
            else one.fini(o);
        } else if (was == 2) {
            if (what < 1) { multi.fini(o); state_of[k] = 0; }
            else if (what < 2) multi.init(o, 48000, 2, 1, 1, map, works[k], 0x80, 1);
            else if (what < 4) multi.reset(o);
            else if (what < 8) TRACE("get %d\n", multi.get[what - 4](o));
            else decode_one(multi.decode, o);
        } else if (what < 1) { if (R(2)) one.fini(o); else one.class_fini((uint8_t *)o - 8); state_of[k] = 0; }
        else if (what < 2) { int r = one.init(o, PICK(rates), PICK(channels), works[k], sizeof works[k], 0); TRACE("again %d\n", r); if (libopus && r) state_of[k] = 0; }
        else if (what < 4) one.reset(o);
        else if (what < 6) TRACE("%d %d\n", one.rate(o), one.ch(o));
        else decode_one(one.decode, o);
    }
    if (s->dump) exit(0);   // not _exit: stdio still has the rest of the old side's file
}
static void manager(int rust, const void *arg) {
    begin(rust, arg); managing = 1; enum { MANAGERS = 3, DECODERS = 6 };
    static uint8_t gm[MANAGERS][0x18], ev[MANAGERS][0x40], gd[DECODERS][0x30]; int up[MANAGERS] = {0}, of[DECODERS];
    if (rust) {
        mgr.fini(NULL);
        if (!mgr.init(NULL, ev[0], 48000, 2, 0, 1, 1, NULL, 0) ||
            !mgr.init(gm[0], NULL, 48000, 2, 0, 1, 1, NULL, 0) ||
            !mgr.dec_init(gd[0], 48000, 2, 0, NULL) || mgr.free_io(NULL) || !mgr.execute(NULL)) _exit(3);
    }
    static const int ios[] = {-1, 0, 1, 2, 5, 20, 255};
    static const size_t rooms[] = {0, 1, 1919, 1920, 3839, 3840, MAX_PCM}, sizes[] = {0, 7, 8, MAX_PACKET, MAX_PACKET + 1};
    for (int i = 0; i < DECODERS; i++) of[i] = -1;
    for (int step = 0; step < 20000; step++) {
        int m = R(MANAGERS), d = R(DECODERS), what = R(64);
        if (!up[m]) { TRACE("manager %d\n", mgr.init(gm[m], ev[m], 48000, 2, 20000000, R(4) - 1, PICK(ios), NULL, 0)); up[m] = 1; }
        if (of[d] < 0) {
            int r = mgr.dec_init(gd[d], R(9) ? 48000 : 96000, 1 + R(2), 20000000, gm[m]); TRACE("decoder %d\n", r);
            if (r) continue;
            of[d] = m;
            if (rust) {
                size_t used = 1;
                if (!mgr.enqueue(gd[d], &used, NULL, 8) || used) _exit(3);
            }
        }
        if (!what) { mgr.fini(gm[m]); mgr.fini(gm[m]); up[m] = 0; for (int i = 0; i < DECODERS; i++) if (of[i] == m) of[i] = MANAGERS; }   // before its decoders; twice does nothing
        else if (what < 3) { one.fini(gd[d]); of[d] = -1; continue; }
        else if (what < 5) one.reset(gd[d]);
        else if (what < 13) TRACE("execute %d\n", mgr.execute(gm[m]));
        else if (what < 38) {
            size_t n = R(20) ? 8 + (size_t)R(R(10) ? 200 : MAX_PACKET - 8) : PICK(sizes), used = 5; for (size_t i = 0; i < n; i++) packet[i] = (uint8_t)rnd();
            int r = mgr.enqueue(gd[d], R(9) ? &used : NULL, packet, n); TRACE("enqueue %d %zu\n", r, used);
        } else {
            int samples = -5; size_t room = R(4) ? MAX_PCM : PICK(rooms); memset(pcm, 0x5a, sizeof pcm);
            if (rust && mgr.count[2](gd[d])) {
                int before = mgr.count[2](gd[d]), refused = -1;
                if (!mgr.dequeue(gd[d], &refused, NULL, sizeof pcm) || refused || mgr.count[2](gd[d]) != before) _exit(3);
            }
            int r = mgr.dequeue(gd[d], R(9) ? &samples : NULL, pcm, room); TRACE("dequeue %d %d %016llx\n", r, samples, (unsigned long long)hash(pcm, sizeof pcm));
        }
        TRACE("%d %d %d", mgr.count[0](gd[d]), mgr.count[1](gd[d]), mgr.count[2](gd[d]));
        for (int i = 0; i < MANAGERS; i++) if (up[i]) TRACE(" %d", mgr.free_io(gm[i]));
        TRACE("\n");
    }
}

// Two threads feed and empty a decoder each, as a sound engine does, and one executes: every packet comes out once and in order,
enum { PACKETS = 20000 };
static uint8_t t_gm[0x18], t_gd[4][0x30], t_ev[0x40]; static _Atomic int feeding;
static void *feed_and_empty(void *d) {
    uint8_t in[12] = {0, 0, 0, 4}; int16_t out[960 * 2]; int sent = 0, got = 0; intptr_t wrong = 0;
    while (got < PACKETS) {
        int before = got; memcpy(in + 8, &sent, 4);
        if (sent < PACKETS && !mgr.enqueue(d, NULL, in, sizeof in)) sent++;
        for (int n = mgr.count[2](d); n > 0; n--, got++) {
            int samples = 0, number = -1; wrong += mgr.dequeue(d, &samples, out, sizeof out) != 0;
            memcpy(&number, out, 4); wrong += samples != 120 || number != got;
        }
        if (got == before) sched_yield();
    }
    feeding--;
    return (void *)wrong;
}
// and two more whose decoders come and go meanwhile, with requests left in them
static void *come_and_go(void *d) {
    uint8_t in[12] = {0, 0, 0, 4}; int16_t out[960 * 2]; intptr_t wrong = 0;
    for (int i = 0; i < 5000; i++) {
        wrong += mgr.dec_init(d, 48000, 2, 20000000, t_gm) != 0;
        for (int k = 0; k < 3; k++) mgr.enqueue(d, NULL, in, sizeof in);
        if (i % 2) one.reset(d);
        mgr.enqueue(d, NULL, in, sizeof in); mgr.dequeue(d, NULL, out, sizeof out); one.fini(d);
    }
    feeding--;
    return (void *)wrong;
}
static void *run_manager(void *arg) { while (feeding) { mgr.execute(t_gm); sched_yield(); } return arg; }
static void threads(int rust, const void *arg) {
    begin(rust, arg); quiet = echoes = 1; feeding = 4; pthread_t feed[4], run;
    mgr.init(t_gm, t_ev, 48000, 2, 20000000, 2, 5, NULL, 0);
    for (int i = 0; i < 2; i++) TRACE("%d ", mgr.dec_init(t_gd[i], 48000, 2, 20000000, t_gm));
    for (int i = 0; i < 4; i++) if (pthread_create(&feed[i], NULL, i < 2 ? feed_and_empty : come_and_go, t_gd[i])) _exit(3);
    if (pthread_create(&run, NULL, run_manager, NULL)) _exit(3);
    for (int i = 0; i < 4; i++) { void *wrong; pthread_join(feed[i], &wrong); TRACE("%d wrong ", (int)(intptr_t)wrong); }
    pthread_join(run, NULL); TRACE("%d %d\n", signals > 0, mgr.free_io(t_gm));
}

static void ends(int rust, const void *arg) {   // what the host cannot answer ends the game, with a line that says why
    const setup *s = arg; begin(rust, s); static uint8_t gm[0x18], ev[0x40]; size_t used; int samples;
    TRACE("way %d\n", s->way);
    switch (s->way) {
        case 0: one.rate(hw[0]); break;
        case 1: one.ch(hw[0]); break;
        case 2: one.reset(hw[0]); break;
        case 3: one.decode(hw[0], &used, &samples, pcm, sizeof pcm, packet, 20); break;
        case 4: multi.reset(hw[0]); break;
        case 5: mgr.free_io(gm); break;
        case 6: mgr.execute(gm); break;
        case 7: mgr.dec_init(hw[0], 48000, 2, 0, gm); break;
        case 8: mgr.enqueue(hw[0], &used, packet, 20); break;
        case 9: mgr.count[0](hw[0]); break;
        case 10: mgr.init(gm, ev, 48000, 2, 0, 1, 1, NULL, 0); mgr.dec_init(hw[0], 48000, 2, 0, gm); mgr.dec_init(hw[0], 48000, 2, 0, gm); break;
        case 11: multi.init(hw[0], 48000, 2, 1, 1, (const uint8_t *)"ab", works[0], 64, 0); one.init(hw[0], 48000, 2, works[0], 64, 0); break;   // with the game's libopus
        case 12: one.wsize(48000, 2, 0); break;   // an sdk that lacks it
    }
}
static char *slurp(const char *base, int side, long *n) {
    char path[4200]; snprintf(path, sizeof path, "%s.%d", base, side); FILE *f = fopen(path, "rb"); if (!f) { perror(path); exit(2); }
    fseek(f, 0, SEEK_END); *n = ftell(f); rewind(f); char *b = malloc((size_t)*n + 1); if (fread(b, 1, (size_t)*n, f) != (size_t)*n) exit(2);
    fclose(f); return b;
}

int main(int argc, char **argv) {
    (void)argc;
    if (old_count != HOOKS) { printf("%d hooks in the old C\n", old_count); return 1; }
    for (int i = 0; i < HOOKS; i++) if (strcmp(old_force[i].name, pn_opus_force[i].name) || strcmp(old_force[i].why, pn_opus_force[i].why)) { printf("hook %d: %s\n", i, pn_opus_force[i].name); failures++; }
    char dump[4100]; snprintf(dump, sizeof dump, "%s.dump", argv[0]);
    static const setup ways[] = {{0}, {.plain = "sdk"}, {.plain = "main"}, {.plain = "main", .sdk = "1"}, {.plain = "main", .sdk = "0"}, {.plain = "main", .sdk = ""}, {.plain = "subsdk0", .lacking = "opus_decoder_ctl"}};
    static const char *const says[] = {"the sdk's software OpusDecoder\n", "are the sdk's own)", "exported by main)", "the sdk's software OpusDecoder\n", "exported by main)", "exported by main)", "are the sdk's own)"};
    for (int i = 0; i < 7; i++) for (int k = 0; k < 3; k++) {
        setup s = ways[i]; rng = 88172645463325252ull + (uint64_t)k * 977; if (!k) s.dump = dump;
        same_trace(says[i], c_interface, &s, k ? says[i] : "codec: Opus packets 2000: ", 0);
        if (k) continue;
        long n[2]; char *b[2]; for (int side = 0; side < 2; side++) b[side] = slurp(dump, side, &n[side]);
        if (n[0] != n[1] || n[0] < 1000000 || memcmp(b[0], b[1], (size_t)n[0])) { printf("DIFF dumps: %ld and %ld bytes\n", n[0], n[1]); failures++; }
        free(b[0]); free(b[1]);
    }
    setup s = {0};
    for (int k = 0; k < 3; k++) { rng = 1234567891011ull + (uint64_t)k * 977; same_trace("manager", manager, &s, "-byte packet failed (", 0); }
    same_trace("threads", threads, &s, "0 0 0 wrong 0 wrong 0 wrong 0 wrong 1 5\n", 0);
    for (int way = 0; way <= 12; way++) {
        s = (setup){.way = way, .plain = way == 11 ? "main" : NULL, .lacking = way == 12 ? "_ZN2nn5codec28GetOpusDecoderWorkBufferSizeEii" : NULL};
        same_trace("an end", ends, &s, "[dm] FATAL ", 1);
    }
    if (!failures) printf("opus: %ld bytes of traces the same\n", traced_bytes);
    return failures != 0;
}
