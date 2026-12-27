// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/movie_aac.rs against the C it was ported from (old_aac.h), each on its own copy of a scripted codec that does the same for the same seed: input
// buffers refused or too small, output formats of other channel counts, rates and encodings, float samples of every kind, outputs outside their buffers, small rooms for the
// samples, and configurations of every length. What both must have alike: the samples and their count, the rate and channels given back, every call of the codec with its
// arguments and what it found in the log by then, and the log. Built and run by tests/test_aac_old_c.py.
#include "old_aac.h"
#include "pn_horizon.h"
#include <fcntl.h>
#include <math.h>
#include <unistd.h>

enum { SESSIONS = 2400, CALLS = 60, ROOM = 20000, TRACE = 1 << 16 };
static int failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

static uint64_t step(uint64_t *s) { *s ^= *s << 13; *s ^= *s >> 7; *s ^= *s << 17; return *s; }
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { return step(&rs); }

// ---- The codec ----
enum { NO_CODEC, REFUSED, NOT_STARTED, NO_NAME, NAMED, IN_REFUSED, IN_TWICE_REFUSED, IN_SMALL, IN_NONE, IN_TAKEN, FORMAT, OTHER_CHANNELS, TOO_MANY_CHANNELS, OTHER_RATE, FLOATS, SHORTS,
       BUFFERS, OUT_NONE, OUT_EMPTY, OUT_OUTSIDE, OUT_TAKEN, OUT_PART_FRAME, NAN_SAMPLE, LOUD_SAMPLE, NOTHING_READY, STATES };
static const char *const state_names[STATES] = {"no codec", "configuration refused", "start refused", "no name", "a name", "input refused", "input refused twice", "small input buffer",
    "no input buffer", "input taken", "format changed", "other channels", "too many channels", "other rate", "floats", "shorts", "buffers changed", "no output buffer", "empty output",
    "output outside", "output taken", "part of a frame", "NaN", "too loud", "nothing ready"};
static long seen[STATES];

typedef struct { int kind; int64_t v[5]; } call;   // v[4]: how long the log is
typedef struct {
    uint64_t seed;
    int refused, floats, channels, live, formats;
    uint8_t in[600], out[9000];
    call *calls;
    long n;
    uint64_t bytes;   // of what the codec was given
} codec;
static codec side[2], *now;
static int logs[2];

static void called(int kind, int64_t a, int64_t b, int64_t c, int64_t d) {
    if (now->n < TRACE) now->calls[now->n] = (call){kind, {a, b, c, d, lseek(2, 0, SEEK_CUR)}};
    now->n++;
}
static void hash(const void *p, size_t n) { for (size_t i = 0; i < n; i++) now->bytes = (now->bytes ^ ((const uint8_t *)p)[i]) * 0x100000001b3ull; }
static int64_t text(const char *s) { hash(s, strlen(s) + 1); return (int64_t)strlen(s); }
static uint64_t pick(unsigned n) { return step(&now->seed) % n; }
static void saw(int state) { if (now == side) seen[state]++; }

AMediaCodec *AMediaCodec_createDecoderByType(const char *mime) {
    called(1, text(mime), 0, 0, 0);
    if (!pick(20)) { saw(NO_CODEC); return NULL; }
    now->live++;
    return (AMediaCodec *)now;
}
media_status_t AMediaCodec_configure(AMediaCodec *c, const AMediaFormat *f, void *surface, void *crypto, uint32_t flags) {
    called(2, (void *)c == now && (const void *)f == now->in, surface != NULL, crypto != NULL, flags);
    if (!pick(20)) { saw(REFUSED); return -10000 - (int)pick(9); }
    return AMEDIA_OK;
}
media_status_t AMediaCodec_start(AMediaCodec *c) {
    called(3, (void *)c == now, 0, 0, 0);
    if (!pick(20)) { saw(NOT_STARTED); return -38; }
    return AMEDIA_OK;
}
media_status_t AMediaCodec_stop(AMediaCodec *c) { called(4, (void *)c == now, 0, 0, 0); return AMEDIA_OK; }
media_status_t AMediaCodec_delete(AMediaCodec *c) { called(5, (void *)c == now, 0, 0, 0); now->live--; return AMEDIA_OK; }
media_status_t AMediaCodec_getName(AMediaCodec *c, char **name) {
    called(6, (void *)c == now, 0, 0, 0);
    if (!pick(4)) { saw(NO_NAME); return -1; }
    saw(NAMED);
    *name = "c2.test.aac.decoder";
    return AMEDIA_OK;
}
void AMediaCodec_releaseName(AMediaCodec *c, char *name) { called(7, (void *)c == now, text(name), 0, 0); }
ssize_t AMediaCodec_dequeueInputBuffer(AMediaCodec *c, int64_t wait) {
    called(8, (void *)c == now, wait, 0, 0);
    if (!pick(now->refused ? 2 : 12)) { saw(wait == 50000 ? IN_TWICE_REFUSED : IN_REFUSED); return -1 - (ssize_t)pick(3); }
    return (ssize_t)pick(8);
}
uint8_t *AMediaCodec_getInputBuffer(AMediaCodec *c, size_t i, size_t *size) {
    called(9, (void *)c == now, (int64_t)i, 0, 0);
    if (!pick(40)) { saw(IN_NONE); return NULL; }
    *size = pick(8) ? sizeof now->in : pick(sizeof now->in);
    if (*size < sizeof now->in) saw(IN_SMALL);
    return now->in;
}
media_status_t AMediaCodec_queueInputBuffer(AMediaCodec *c, size_t i, off_t offset, size_t size, uint64_t time, uint32_t flags) {
    called(10, (void *)c == now && !flags, (int64_t)i << 32 | (int64_t)offset, (int64_t)size, (int64_t)time);
    if (size) saw(IN_TAKEN);
    hash(now->in, size);
    return AMEDIA_OK;
}
static void samples(int n) {   // n bytes of what the codec outputs now
    if (!now->floats) {
        for (int i = 0; i < n; i += 8) { uint64_t v = step(&now->seed); memcpy(now->out + i, &v, 8); }
        return;
    }
    for (int i = 0; i < n; i += 4) {
        uint64_t v = step(&now->seed);
        float f = (float)(int32_t)v / 2147483648.f;
        switch (v >> 40 & 63) {
        case 0: f = NAN; saw(NAN_SAMPLE); break;
        case 1: f = -NAN; break;
        case 2: f = INFINITY; break;
        case 3: f = -INFINITY; break;
        case 4: f *= 4; saw(LOUD_SAMPLE); break;
        case 5: f = 1; break;
        case 6: f = -1; break;
        case 7: f = -32768.f / 32767.f; break;
        case 8: f *= 1e30f; break;
        case 9: f *= 1e-30f; break;
        case 10: f = -0.f; break;
        case 11: { uint32_t b = (uint32_t)(v >> 8); memcpy(&f, &b, 4); break; }   // any bits at all
        }
        memcpy(now->out + i, &f, 4);
    }
}
ssize_t AMediaCodec_dequeueOutputBuffer(AMediaCodec *c, AMediaCodecBufferInfo *info, int64_t wait) {
    called(11, (void *)c == now, wait, 0, 0);
    unsigned what = (unsigned)pick(32);
    if (what < 14) { saw(NOTHING_READY); return -1; }
    if (what == 14) return -4 - (ssize_t)pick(3);   // an error
    if (what == 15) { saw(BUFFERS); return AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED; }
    if (what == 16) { saw(FORMAT); now->formats++; return AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED; }
    *info = (AMediaCodecBufferInfo){0, 0, (int64_t)step(&now->seed), (uint32_t)pick(8)};
    int frame = (now->floats ? 4 : 2) * now->channels;
    unsigned kind = (unsigned)pick(16);
    if (kind == 0) info->size = -(int)pick(3);
    else if (kind == 1) info->size = (int)pick(80);   // part of a frame at its end, or less than one
    else if (kind == 2) info->size = 2048 * frame > 8000 ? 8000 : 2048 * frame;
    else info->size = frame * (int)pick(64);
    if (info->size <= 0) saw(OUT_EMPTY);
    else if (info->size % frame) saw(OUT_PART_FRAME);
    if (!pick(3)) info->offset = (int)pick(300);   // odd ones too
    if (!pick(24)) info->offset = -info->size - 1 - (int)pick(9);   // before the buffer, with its end too: with its end inside, the C read there
    return (ssize_t)pick(8);
}
uint8_t *AMediaCodec_getOutputBuffer(AMediaCodec *c, size_t i, size_t *size) {
    called(12, (void *)c == now, (int64_t)i, 0, 0);
    if (!pick(40)) { saw(OUT_NONE); return NULL; }
    *size = pick(12) ? sizeof now->out : pick(400);
    if (*size < sizeof now->out) saw(OUT_OUTSIDE);
    else saw(OUT_TAKEN);
    if (now->floats) saw(FLOATS); else saw(SHORTS);
    samples((int)sizeof now->out);
    return now->out;
}
media_status_t AMediaCodec_releaseOutputBuffer(AMediaCodec *c, size_t i, bool render) { called(13, (void *)c == now, (int64_t)i, render, 0); return AMEDIA_OK; }
AMediaFormat *AMediaCodec_getOutputFormat(AMediaCodec *c) { called(14, (void *)c == now, 0, 0, 0); return (AMediaFormat *)now->in; }
AMediaFormat *AMediaFormat_new(void) { called(15, 0, 0, 0, 0); now->formats++; return (AMediaFormat *)now->in; }
media_status_t AMediaFormat_delete(AMediaFormat *f) { called(16, (void *)f == now->in, 0, 0, 0); now->formats--; return AMEDIA_OK; }
void AMediaFormat_setString(AMediaFormat *f, const char *k, const char *v) { called(17, (void *)f == now->in, text(k), text(v), 0); }
void AMediaFormat_setInt32(AMediaFormat *f, const char *k, int32_t v) {
    called(18, (void *)f == now->in, text(k), v, 0);
    if (!strcmp(k, AMEDIAFORMAT_KEY_CHANNEL_COUNT)) now->channels = v;
}
void AMediaFormat_setBuffer(AMediaFormat *f, const char *k, const void *d, size_t n) { called(19, (void *)f == now->in, text(k), (int64_t)n, 0); hash(d, n); }
bool AMediaFormat_getInt32(AMediaFormat *f, const char *k, int32_t *v) {
    called(20, (void *)f == now->in, text(k), 0, 0);
    if (!pick(4)) return false;
    if (!strcmp(k, AMEDIAFORMAT_KEY_CHANNEL_COUNT)) {
        *v = pick(6) ? 1 + (int)pick(8) : (int)pick(40) - 10;
        if (*v < 1 || *v > 8) saw(TOO_MANY_CHANNELS);
        else { if (*v != now->channels) saw(OTHER_CHANNELS); now->channels = *v; }
    } else if (!strcmp(k, AMEDIAFORMAT_KEY_PCM_ENCODING)) {
        *v = pick(8) ? 2 + 2 * (int)pick(2) : (int)pick(24);
        now->floats = *v == 4;
    } else {
        *v = pick(2) ? 48000 : 96000;
        saw(OTHER_RATE);
    }
    return true;
}
#define AS(field, fn) .field = (__typeof__(((PnAacCodec *)0)->field))fn
static const PnAacCodec api = {
    AS(create_decoder, AMediaCodec_createDecoderByType), AS(configure, AMediaCodec_configure), AS(start, AMediaCodec_start), AS(stop, AMediaCodec_stop),
    AS(delete_codec, AMediaCodec_delete), AS(name, AMediaCodec_getName), AS(release_name, AMediaCodec_releaseName), AS(dequeue_input, AMediaCodec_dequeueInputBuffer),
    AS(input, AMediaCodec_getInputBuffer), AS(queue_input, AMediaCodec_queueInputBuffer), AS(dequeue_output, AMediaCodec_dequeueOutputBuffer), AS(output, AMediaCodec_getOutputBuffer),
    AS(release_output, AMediaCodec_releaseOutputBuffer), AS(output_format, AMediaCodec_getOutputFormat), AS(new_format, AMediaFormat_new), AS(delete_format, AMediaFormat_delete),
    AS(set_string, AMediaFormat_setString), AS(set_int32, AMediaFormat_setInt32), AS(set_buffer, AMediaFormat_setBuffer), AS(get_int32, AMediaFormat_getInt32),
};

// ---- Both sides ----
static void on(int i) { now = &side[i]; dup2(logs[i], 2); }
static size_t log_of(int i, char *to, size_t room) { ssize_t n = pread(logs[i], to, room, 0); return n < 0 ? 0 : (size_t)n; }

static long decodes, given, partial, primed, configs, both_logs;
static void session(int number) {
    static int16_t a[ROOM], b[ROOM];
    static char la[1 << 16], lb[1 << 16];
    uint64_t seed = rnd() | 1;
    int refused = !(rnd() % 6);
    for (int i = 0; i < 2; i++) {
        call *calls = side[i].calls;
        memset(&side[i], 0, sizeof side[i]);
        side[i].seed = seed;
        side[i].refused = refused;
        side[i].calls = calls;
        if (ftruncate(logs[i], 0)) exit(2);
        lseek(logs[i], 0, SEEK_SET);
    }
    uint8_t asc[80];
    for (size_t i = 0; i < sizeof asc; i++) asc[i] = (uint8_t)rnd();
    static const int rates[] = {0, 0, -1, 48000, 44100, 7350, 96000, 12345}, counts[] = {0, 0, -3, 1, 2, 2, 6, 8, 9, 17};
    static const int lengths[] = {0, 0, 2, 2, 2, 2, 5, 1, 64, 65, 80, -1};
    int n = lengths[rnd() % 12], ra = rates[rnd() % 8], ca = counts[rnd() % 10], rb = ra, cb = ca;
    configs += n == 1 || n > 64;
    on(0);
    maac *old = maac_new(&ra, &ca, asc, n);
    on(1);
    PnAac *new = pn_hz_aac_new(&api, &rb, &cb, asc, n);
    SAME(!old == !new && ra == rb && ca == cb, "session %d: %p %d Hz %d channels, %p %d Hz %d channels", number, (void *)old, ra, ca, (void *)new, rb, cb);
    for (int k = 0; old && new && k < CALLS; k++) {
        uint8_t packet[640];
        int size = rnd() % 10 ? 1 + (int)(rnd() % 600) : (int)(rnd() % 640) - 20;
        for (size_t i = 0; i < sizeof packet; i += 8) { uint64_t v = rnd(); memcpy(packet + i, &v, 8); }
        int64_t time = rnd() % 8 ? (int64_t)(rnd() >> 20) : -(int64_t)(rnd() >> 20);
        int most = rnd() % 4 ? 1024 * ca : (int)(rnd() % 40);
        memset(a, 0x5a, sizeof a);
        memset(b, 0x5a, sizeof b);
        on(0);
        int va = maac_decode(old, packet, size, time, a, most);
        on(1);
        int vb = pn_hz_aac_decode(new, packet, size, time, b, most);
        SAME(va == vb && !memcmp(a, b, sizeof a), "session %d, call %d: %d samples, %d", number, k, va, vb);
        decodes++;
        given += va;
        primed += !va;
        partial += va && old->fn;
    }
    on(0);
    maac_free(old);
    on(1);
    pn_hz_aac_free(new);
    SAME(side[0].n == side[1].n && side[0].n <= TRACE, "session %d: %ld calls of the codec, %ld", number, side[0].n, side[1].n);
    for (long i = 0; i < side[0].n && i < side[1].n && i < TRACE; i++) {
        call *x = &side[0].calls[i], *y = &side[1].calls[i];
        if (x->kind == y->kind && !memcmp(x->v, y->v, sizeof x->v)) continue;
        SAME(0, "session %d: call %ld of the codec is %d (%lld %lld %lld %lld, log %lld), %d (%lld %lld %lld %lld, log %lld)", number, i, x->kind, (long long)x->v[0], (long long)x->v[1],
             (long long)x->v[2], (long long)x->v[3], (long long)x->v[4], y->kind, (long long)y->v[0], (long long)y->v[1], (long long)y->v[2], (long long)y->v[3], (long long)y->v[4]);
        break;
    }
    SAME(side[0].bytes == side[1].bytes, "session %d: the codec was given other bytes", number);
    SAME(!side[0].live && !side[1].live, "session %d: a codec is left (%d, %d)", number, side[0].live, side[1].live);
    size_t na = log_of(0, la, sizeof la), nb = log_of(1, lb, sizeof lb);
    SAME(na == nb && !memcmp(la, lb, na), "session %d: the log\n%.*s\n%.*s", number, (int)na, la, (int)nb, lb);
    both_logs += (long)na;
}

int main(void) {
    int err = dup(2);
    for (int i = 0; i < 2; i++) {
        char name[] = "/tmp/compare_aac.XXXXXX";
        logs[i] = mkstemp(name);
        side[i].calls = malloc(TRACE * sizeof(call));
        if (logs[i] < 0 || !side[i].calls) return 2;
        unlink(name);
    }
    for (int i = 0; i < SESSIONS; i++) session(i);
    dup2(err, 2);
    for (int i = 0; i < STATES; i++) if (!seen[i]) { printf("never reached: %s\n", state_names[i]); failed++; }
    if (decodes < 100000 || !given || !partial || !primed || !configs || !both_logs) { puts("a state was never reached"); failed++; }
    printf("AAC: %s (%ld decode calls, %ld samples, %ld with more waiting, %ld with none, %ld bytes of log)\n", failed ? "FAILED" : "as the old C", decodes, given, partial, primed, both_logs);
    return failed != 0;
}
