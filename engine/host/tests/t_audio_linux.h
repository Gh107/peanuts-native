// hle_audio.c built for Linux as if for Android (stubbed AAudio, -Istub_aaudio): the prelude and NDK stand-ins t_audio_spsc and t_output_stream share (t_audio_feed keeps its own copy)
#include <stdbool.h>
#include "../hle.h"
// the take-overs' trampolines are arm64 assembly and a section table: on Linux they are plain functions nothing calls
#undef HLE_FORCE
#undef HLE_FORCE_BIG
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__) __attribute__((unused)); static ret cname(__VA_ARGS__)
#define HLE_FORCE_BIG HLE_FORCE
#include <semaphore.h>
#include <time.h>
plat_sem_t *plat_sem_create(long v) { sem_t *s = malloc(sizeof *s); sem_init(s, 0, (unsigned)v); return (plat_sem_t *)s; }
void plat_sem_signal(plat_sem_t *s) { if (s) sem_post((sem_t *)s); }
int plat_sem_wait_ns(plat_sem_t *s, int64_t ns) {
    if (!s) return -1;
    if (ns < 0) return sem_wait((sem_t *)s) ? -1 : 0;
    struct timespec t; clock_gettime(CLOCK_REALTIME, &t);
    t.tv_sec += ns / 1000000000; t.tv_nsec += ns % 1000000000;
    if (t.tv_nsec >= 1000000000) { t.tv_sec++; t.tv_nsec -= 1000000000; }
    return sem_timedwait((sem_t *)s, &t) ? -1 : 0;
}
void plat_sem_destroy(plat_sem_t *s) { if (s) { sem_destroy((sem_t *)s); free(s); } }
void *dm_bigstack_caller(void *ra) { return ra; }
__thread _Atomic int dm_host_work;   // defined by the graphics host in a full build
uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + t.tv_nsec; }
static struct { const void *k; void *v; } om[8];
void *objmap_get(const void *k) { for (int i = 0; i < 8; i++) if (om[i].k == k) return om[i].v; return NULL; }
void objmap_put(const void *k, void *v) { for (int i = 0; i < 8; i++) if (!om[i].k) { om[i].k = k; om[i].v = v; return; } }
void *objmap_del(const void *k) { for (int i = 0; i < 8; i++) if (om[i].k == k) { om[i].k = 0; return om[i].v; } return NULL; }
void hle_bind_system_event(void *g, int autoclear) { (void)g; (void)autoclear; }
module_t *module_of(const void *p) { (void)p; return NULL; }   // call sites in the log: no guest modules in the unit test
int dm_guest_as_contains(uintptr_t a) { (void)a; return 0; }   // hle_svc.c: no guest address space in the unit test, so the big-stack take-overs (Start / Stop / CloseAudioOut, rt-scheduler big_stack.rs) run on the calling host stack
void dm_host_helper_qos(plat_qos_t q) { (void)q; }   // hle_thread.c: the helper threads keep the default class in the unit test
#include "../hle_audio.c"
// the buffer event: its state, and what GetReleasedAudioOutBuffer did to it (exchanges, so that each sees what came before the last, as the host's lock gives it)
static _Atomic int ev_set, ev_touched; static void (*ev_before_clear)(void);
int hle_signal_bound_system_event(void *g) { (void)g; atomic_fetch_add(&ev_touched, 1); atomic_exchange(&ev_set, 1); return 1; }
void hle_clear_system_event(void *g) { (void)g; if (ev_before_clear) ev_before_clear(); atomic_fetch_add(&ev_touched, 1); atomic_exchange(&ev_set, 0); }

// the NDK's calls the stream's open and close reach; no test starts a stream
aaudio_result_t AAudio_createStreamBuilder(AAudioStreamBuilder **b) { (void)b; return -1; }
const char *AAudio_convertResultToText(aaudio_result_t r) { (void)r; return "stub"; }
const char *AAudio_convertStreamStateToText(aaudio_stream_state_t s) { (void)s; return "stub"; }
#define SETTER(name) void AAudioStreamBuilder_set##name(AAudioStreamBuilder *b, int v) { (void)b; (void)v; }
SETTER(Direction) SETTER(PerformanceMode) SETTER(SharingMode) SETTER(Format) SETTER(ChannelCount) SETTER(SampleRate) SETTER(Usage) SETTER(ContentType)
void AAudioStreamBuilder_setDataCallback(AAudioStreamBuilder *b, AAudioStream_dataCallback f, void *c) { (void)b; (void)f; (void)c; }
void AAudioStreamBuilder_setErrorCallback(AAudioStreamBuilder *b, AAudioStream_errorCallback f, void *c) { (void)b; (void)f; (void)c; }
aaudio_result_t AAudioStreamBuilder_openStream(AAudioStreamBuilder *b, AAudioStream **s) { (void)b; (void)s; return -1; }
aaudio_result_t AAudioStreamBuilder_delete(AAudioStreamBuilder *b) { (void)b; return 0; }
#define ZERO(name) int32_t AAudioStream_##name(AAudioStream *s) { (void)s; return 0; }
ZERO(close) ZERO(requestStart) ZERO(requestStop) ZERO(getBufferCapacityInFrames) ZERO(getDeviceId) ZERO(getFramesPerBurst) ZERO(getPerformanceMode) ZERO(getSampleRate) ZERO(getSharingMode) ZERO(getState)
aaudio_result_t AAudioStream_setBufferSizeInFrames(AAudioStream *s, int32_t n) { (void)s; return n; }
aaudio_result_t AAudioStream_waitForStateChange(AAudioStream *s, aaudio_stream_state_t i, aaudio_stream_state_t *o, int64_t t) { (void)s; (void)i; (void)o; (void)t; return -1; }
