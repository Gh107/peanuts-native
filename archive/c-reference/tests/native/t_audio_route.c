// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The sound's way back after the headphones go: hle_audio.c as it is, over an AAudio of this file (engine/host/tests/stub_aaudio), whose streams call back in real time and are lost
// when the route changes, as Android's are. The launcher tells of the change a moment later (dm_audio_reset). Built by tests/test_audio_route.py
#include <stdbool.h>
#include "engine/host/hle.h"
// the take-overs' trampolines are arm64 assembly and a section table: here they are plain functions nothing calls
#undef HLE_FORCE
#undef HLE_FORCE_BIG
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__) __attribute__((unused)); static ret cname(__VA_ARGS__)
#define HLE_FORCE_BIG HLE_FORCE
#include "engine/host/hle_audio.c"
#include <assert.h>
#include <semaphore.h>
#include <time.h>

plat_sem_t *plat_sem_create(long v) { sem_t *s = malloc(sizeof *s); sem_init(s, 0, (unsigned)v); return (plat_sem_t *)s; }
void plat_sem_signal(plat_sem_t *s) { sem_post((sem_t *)s); }
int plat_sem_wait_ns(plat_sem_t *s, int64_t ns) { (void)ns; return sem_wait((sem_t *)s); }
void plat_sem_destroy(plat_sem_t *s) { free(s); }
void *dm_bigstack_caller(void *ra) { return ra; }
__thread _Atomic int dm_host_work;
uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + t.tv_nsec; }
static void *one_key, *one_out;   // the one output of this test
void *objmap_get(const void *k) { return k == one_key ? one_out : NULL; }
void objmap_put(const void *k, void *v) { one_key = (void *)k, one_out = v; }
void *objmap_del(const void *k) { (void)k; return one_out; }
void hle_signal_system_event(void *g) { (void)g; }
int hle_signal_bound_system_event(void *g) { (void)g; return 1; }
void hle_clear_system_event(void *g) { (void)g; }
void hle_bind_system_event(void *g, int ac) { (void)g; (void)ac; }
module_t *module_of(const void *p) { (void)p; return NULL; }
int dm_guest_as_contains(uintptr_t a) { (void)a; return 0; }
void dm_host_helper_qos(plat_qos_t q) { (void)q; }

const char *AAudio_convertResultToText(aaudio_result_t r) { (void)r; return "stub"; }
const char *AAudio_convertStreamStateToText(aaudio_stream_state_t s) { (void)s; return "stub"; }
#define SETTER(name) void AAudioStreamBuilder_set##name(AAudioStreamBuilder *b, int v) { (void)b; (void)v; }
SETTER(Direction) SETTER(SharingMode) SETTER(Format) SETTER(ChannelCount) SETTER(SampleRate) SETTER(Usage) SETTER(ContentType)
#define ZERO(name) int32_t AAudioStream_##name(AAudioStream *s) { (void)s; return 0; }
ZERO(getBufferCapacityInFrames) ZERO(getPerformanceMode) ZERO(getSharingMode)
int32_t AAudioStream_getFramesPerBurst(AAudioStream *s) { (void)s; return 192; }
int32_t AAudioStream_getSampleRate(AAudioStream *s) { (void)s; return RATE; }
aaudio_result_t AAudioStream_setBufferSizeInFrames(AAudioStream *s, int32_t n) { (void)s; return n; }
aaudio_result_t AAudioStream_waitForStateChange(AAudioStream *s, aaudio_stream_state_t i, aaudio_stream_state_t *o, int64_t t) { (void)s; (void)i; (void)o; (void)t; return -1; }

static AAudioStream_dataCallback on_data; static AAudioStream_errorCallback on_error; static void *on_ctx;
static int low_latency; void AAudioStreamBuilder_setPerformanceMode(AAudioStreamBuilder *b, int v) { (void)b; low_latency = v == AAUDIO_PERFORMANCE_MODE_LOW_LATENCY; }
struct AAudioStream { pthread_t t; _Atomic int run; int route; void *ctx; };
static AAudioStream *shared;   // the low latency stream that is open: another one joins it, on its device
static _Atomic int route = 1, started, refuse, silent, nameless;   // the device's current route; streams started so far; how many starts fail; a phone that does not tell a stream it was left behind; one that does not name the device
static _Atomic uint64_t sound;   // when a stream last called back
static void *device(void *p) {
    AAudioStream *s = p; static int16_t out[192 * 2];
    while (atomic_load(&s->run)) {
        if (s->route != atomic_load(&route) && !atomic_load(&silent)) { on_error(s, s->ctx, AAUDIO_ERROR_DISCONNECTED); return NULL; }
        on_data(s, s->ctx, out, 192); atomic_store(&sound, now_ns());
        usleep(4000);
    }
    return NULL;
}
aaudio_result_t AAudio_createStreamBuilder(AAudioStreamBuilder **b) { (void)b; return AAUDIO_OK; }
aaudio_result_t AAudioStreamBuilder_openStream(AAudioStreamBuilder *b, AAudioStream **s) { (void)b; *s = calloc(1, sizeof **s); (*s)->route = low_latency && shared ? shared->route : atomic_load(&route); (*s)->ctx = on_ctx; if (low_latency && !shared) shared = *s; return AAUDIO_OK; }
int32_t AAudioStream_getDeviceId(AAudioStream *s) { return atomic_load(&nameless) ? 0 : s->route; }
aaudio_result_t AAudioStreamBuilder_delete(AAudioStreamBuilder *b) { (void)b; return 0; }
void AAudioStreamBuilder_setDataCallback(AAudioStreamBuilder *b, AAudioStream_dataCallback f, void *c) { (void)b; on_data = f; on_ctx = c; }
void AAudioStreamBuilder_setErrorCallback(AAudioStreamBuilder *b, AAudioStream_errorCallback f, void *c) { (void)b; (void)c; on_error = f; }
aaudio_result_t AAudioStream_requestStart(AAudioStream *s) {
    if (atomic_load(&refuse) > 0) { atomic_fetch_sub(&refuse, 1); return -1; }
    atomic_fetch_add(&started, 1); atomic_store(&s->run, 1);
    return pthread_create(&s->t, NULL, device, s);
}
aaudio_result_t AAudioStream_requestStop(AAudioStream *s) { if (atomic_exchange(&s->run, 0)) pthread_join(s->t, NULL); return AAUDIO_OK; }
aaudio_result_t AAudioStream_close(AAudioStream *s) { AAudioStream_requestStop(s); if (s == shared) shared = NULL; free(s); return AAUDIO_OK; }
aaudio_stream_state_t AAudioStream_getState(AAudioStream *s) { return s->route != atomic_load(&route) ? AAUDIO_STREAM_STATE_DISCONNECTED : AAUDIO_STREAM_STATE_STOPPED; }

static int within(int ms, int starts) {
    for (uint64_t end = now_ns() + (uint64_t)ms * 1000000; atomic_load(&started) < starts && now_ns() < end;) usleep(1000);
    return atomic_load(&started) >= starts;
}
static uint64_t change_route(void) { uint64_t t = now_ns(); atomic_fetch_add(&route, 1); return t; }
int main(void) {
    setvbuf(stdout, NULL, _IONBF, 0);
    void *out = dm_pcmout_open(2);
    dm_pcmout_start(out);
    assert(within(5000, 1)); usleep(1100000);
    uint64_t t = change_route();   // the watchdog finds the lost stream
    assert(within(900, 2) && "sound is back in less than the second it used to wait");
    printf("audio route: a stream again %llu ms after the change\n", (unsigned long long)((now_ns() - t) / 1000000));
    dm_audio_reset(); dm_audio_reset();   // the launcher's word of the same change, and of a device that no sound goes to
    assert(atomic_load(&started) == 2 && "a stream that plays where a new one would is left alone");
    atomic_store(&silent, 1); change_route(); usleep(200000);
    assert(atomic_load(&started) == 2);
    dm_audio_reset();
    assert(atomic_load(&started) == 3 && "one left behind on the old device is opened again at the launcher's word");
    atomic_store(&silent, 0);
    usleep(1100000); atomic_store(&refuse, 2); change_route();   // the new device is not ready yet: the silent sink stands in
    for (uint64_t end = now_ns() + 900000000; atomic_load(&refuse) == 2 && now_ns() < end;) usleep(1000);
    assert(atomic_load(&refuse) < 2 && atomic_load(&started) == 3);
    atomic_store(&refuse, 0);
    dm_audio_reset();   // now it is, and the launcher says so
    assert(atomic_load(&started) == 4 && "an output the silent sink stands in for plays again at the launcher's word, not at the next retry");
    for (uint64_t from = now_ns(), end = from + 5000000000; atomic_load(&sound) < from;) { assert(now_ns() < end && "and calls back"); usleep(1000); }
    atomic_store(&nameless, 1); dm_audio_reset();
    assert(atomic_load(&started) == 5 && "where Android does not name the device, a stream could be left behind: opened again");
    dm_pcmout_close(out);
    puts("audio route: passed");
    return 0;
}
