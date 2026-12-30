// The stand-ins nvn_present.c is built with. The clock stands still but for what the inputs and the waits here move it by, so both sides read the same times
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>
#include "nvn_obj.h"
#include "pn_scheduler.h"
#ifdef NEW
#include <sys/syscall.h>
#include "rust_calls.h"
#define g_tsv_flush() test_table_flush()
#else
#define g_tsv_flush() (g_tsv ? fflush(g_tsv) : 1)
#endif

static uint64_t sum = 0xcbf29ce484222325ull;
static void num(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 0xff)) * 0x100000001b3ull; }
static uint64_t random_state = 1;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
#define LOG(fmt, ...) fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__)   // as dm.h: the Rust part writes its lines there itself
#define ONCE_LOG(...) do { static int once_; if (!once_++) LOG("[nvn] " __VA_ARGS__); } while (0)
#define NVN(name, ret, ...) static ret h_##name(__VA_ARGS__)
#define NVN_NOPROTO NVN
#define CTX(t) ((const tex_t *)(t))
#define DM_MEM_CAP_DEFAULT_GB 0
#define DM_GAME_FPS_TARGET 0
#define DM_GAME_FPS_HOLD 1
#define DM_GAME_PRESENT_DISPLAY 0

// ---- switches: NAME=value;NAME=value
static const char *switches;
#define pn_env_get switch_of
static const char *switch_of(const char *name) {
    static char found[16][256]; static int used; size_t n = strlen(name);
    for (const char *s = switches; s && *s; s = strchr(s, ';') ? strchr(s, ';') + 1 : NULL)
        if (!strncmp(s, name, n) && s[n] == '=') { char *to = found[used++ % 16]; snprintf(to, 256, "%.*s", (int)strcspn(s + n + 1, ";"), s + n + 1); return to; }
    return NULL;
}
static bool thermal_cap_switch(void) {   // rt-config reads the process's environment, not these switches
    const char *e = pn_env_get("DM_THERMAL_CAP");
    return e && *e && strcmp(e, "0") != 0;
}
#define pn_rt_config_thermal_cap_env(...) thermal_cap_switch()

// ---- time
static uint64_t clock_now = 5000000000ull, cpu_now = 1000000000ull;
uint64_t g_t0_ns = 4000000000ull;
uint64_t now_ns(void) { return clock_now; }
static uint64_t guest_ns(void) { return clock_now / 2; }
static int detclock;
static int dm_detclock_enabled(void) { return detclock; }
typedef struct { uint32_t numer, denom; } plat_timebase_t;
static void plat_timebase(plat_timebase_t *t) { t->numer = 1; t->denom = 1; }
static uint64_t plat_abs_time(void) { return clock_now; }
static uint64_t plat_clock_ns(clockid_t c) { (void)c; return cpu_now; }
#ifdef NEW
int clock_gettime(clockid_t c, struct timespec *to) {   // the wall clock of the DM_MARK_DRAWS line
    if (c != CLOCK_REALTIME) return (int)syscall(SYS_clock_gettime, c, to);
    to->tv_sec = 1700000000; to->tv_nsec = 5000000; return 0;
}
#else
#define clock_gettime(c, to) ((to)->tv_sec = 1700000000, (to)->tv_nsec = 5000000, 0)
#endif
static uint64_t late;   // a wait ends this much after its time
static void plat_wait_until(uint64_t t) { num(1); num(t); if (t > clock_now) clock_now = t; clock_now += late; }
int usleep(useconds_t us) { num(2); num(us); clock_now += us * 1000ull; return 0; }
static int64_t footprint = 700ll << 20;
static int64_t plat_footprint_bytes(void) { return footprint; }
enum { PLAT_QOS_UNSPECIFIED };
static struct rusage usage;
int getrusage(int who, struct rusage *to) { (void)who; *to = usage; return 0; }

// ---- the host and the rest of the layer
typedef struct { char name[16]; uint8_t *base; } module_t;
static module_t *module_of(const void *p) { (void)p; return NULL; }
#define dm_host_mutex_lock pthread_mutex_lock
enum { TOUCHED = 24 };   // functions whose calls and time the inputs raise, by their place in names.txt
static int touched(int i);
#ifdef NEW
#define COUNT(i) ((_Atomic uint64_t *)&nvn_slot[touched(i)].cnt)
#define TICKS(i) ((_Atomic uint64_t *)&nvn_prof_ticks[touched(i)])
extern _Atomic uint64_t g_sync_ns;
static uint64_t g_fs_start, g_fs_wait;
#else
typedef struct { _Atomic uint64_t cnt; void *fn; } nvn_slot_t;
#undef NVN_NFUNC
static const char *const nvn_names[] = {
ALL_NAMES
};
enum { NVN_NFUNC = sizeof nvn_names / sizeof nvn_names[0] };
static nvn_slot_t nvn_slot[NVN_NFUNC]; static void *nvn_real[NVN_NFUNC]; static _Atomic uint64_t nvn_prof_ticks[NVN_NFUNC], g_sync_ns;
#define COUNT(i) (&nvn_slot[touched(i)].cnt)
#define TICKS(i) (&nvn_prof_ticks[touched(i)])
#endif
static int touched(int i) {   // the submission is one of them: its time is told on its own
    static int submit = -1; if (submit < 0) while (strcmp(nvn_names[++submit], "nvnQueueSubmitCommands")) {}
    return i ? i * 29 : submit;
}
static int counting; static int nvn_counting(void) { return counting; }
// other parts of the layer, of which the sets of theirs have more
static void cs_dump(void) {}
static void pc_log(uint64_t n) { (void)n; }
static void shp_report(uint64_t n) { (void)n; }
static int dm_gfx_fileback_line(char *b, size_t n) { (void)b; (void)n; return 0; }
#ifdef NEW   // the old C has its own for when the host is not there
static void dm_fps_lock_tick(void) {}
static void dm_fps_step_fold(void) {}
static void dm_ue_cvar_tick(void) {}
static void dm_host_work_add(int n) { (void)n; }
static void dm_thread_native_wait(int entering) { (void)entering; }
#endif
static void dm_guest_frame_tick(void) { num(6); }
static void dm_cheats_present(void) { num(7); }
int dm_thermal_now(void);
static int thermal, movie, limit;
int dm_thermal_now(void) { return thermal; }
extern uint8_t *dm_fps_state;
static int dm_fps_elapsed_step(void) { return dm_fps_state && ((uint32_t *)dm_fps_state)[15] == 1; }
int nxhost_fps_limit_get(void) { return limit; }
double dm_brightness_now(void) { return -1; }
int dm_movie_playing(void) { return movie; }
void dm_vi_layer_crop(int c[4]) { memset(c, 0, 16); }
void dm_vi_frame_queued(uint64_t f) { num(8); num(f); }
void dm_perf_time_constraint(uint64_t ns) { num(9); num(ns); }
static void nvn_cap_submit(int n, const uint64_t *h) { (void)n; (void)h; }
static void nvn_cap_submit_end(void) {}
static void nvn_cap_present(const tex_t *t, const int *crop) { (void)t; num((uint64_t)crop[2]); }

// ---- the replay: its counters, moved on by the inputs
static struct { uint64_t passes, draws, up, reup, faults, pages, calls, prot, prot_ns, follow[NVN_TF_N], libs, psos, lib_ns, pso_ns, bytes, hybrid, upload_ns, drawable_ns, open_ns, read_ns, read_bytes, wait, wait_max, sleep, native; } made;
void gpb_stats(uint64_t *p, uint64_t *d) { *p = made.passes; *d = made.draws; }
void gpb_pkg_stats(uint64_t *a, uint64_t *b) { *a = made.up; *b = made.reup; }
void nvn_dirty_stats(uint64_t *a, uint64_t *b) { *a = *b = 0; }
void nvn_dirty_mp_stats(uint64_t *a, uint64_t *b, uint64_t *c) { *a = *b = *c = 0; }
void nvn_dirty_mp_fail(uint64_t *n, int *e) { *n = 0; *e = 0; }
void nvn_tex_follow_counts(uint64_t *c) { memcpy(c, made.follow, sizeof made.follow); }
void gpb_create_stats(uint64_t *a, uint64_t *b) { *a = made.libs; *b = made.psos; }
void gpb_create_ns(uint64_t *a, uint64_t *b) { *a = made.lib_ns; *b = made.pso_ns; }
void gpb_hybrid_stats(uint64_t *a, uint64_t *b, uint64_t *c) { *a = made.hybrid; *b = *c = 0; }
uint64_t gpb_upload_bytes(void) { return made.bytes; }
uint64_t gpb_upload_ns_take(void) { uint64_t v = made.upload_ns; made.upload_ns = 0; return v; }
uint64_t gpb_drawable_ns_take(void) { uint64_t v = made.drawable_ns; made.drawable_ns = 0; return v; }
unsigned gpb_cpu_tex_count(void) { return 17; }
static double gpu_ms[64]; static uint64_t presented[64]; static uint64_t tickets;   // presented: 0 not known, 1 dropped, else its time in ns
double gpb_gpu_ms(uint64_t f) { return gpu_ms[f % 64]; }
double gpb_presented_time(uint64_t t) { uint64_t v = t ? presented[t % 64] : 0; return v == 1 ? -1 : v / 1e9; }
void gpb_frame_extra(uint64_t f, char *out, size_t n) { if (f % 3) snprintf(out, n, "pipelines %llu", (unsigned long long)f); else out[0] = 0; }
void gpb_gpu_extra(uint64_t f, char *out, size_t n) { if (f % 2) snprintf(out, n, " (passes %llu)", (unsigned long long)f); else out[0] = 0; }
void gpb_pso_line(char *out, size_t n) { snprintf(out, n, "%llu made", (unsigned long long)made.psos); }
void vka_tex_follow_line(unsigned long long f) { num(f); }
uint64_t vka_panel_tick(uint64_t p) { return p ? p + 47000 : 0; }
void vka_panel_line(unsigned long long f, const double *iv, unsigned n, uint64_t a, uint64_t b) { num(f); num(n); for (unsigned i = 0; i < n; i++) num((uint64_t)(int64_t)(iv[i] * 1e6)); num(a); num(b); }
int gpb_has_window(void); static int window = 1; int gpb_has_window(void) { return window; }
int gpb_display_hz(void) { return window ? 60 : 0; }
int nvn_game_fps(void);
int gpb_fps_target(void) { return nvn_game_fps(); }
uint64_t gpb_present(const tex_t *t, double period, const int *crop) { (void)t; (void)crop; num(10); num((uint64_t)(period * 1e9)); clock_now += 90000; return ++tickets; }
uint64_t gpb_last_fence(void) { return tickets * 3; }
uint64_t gpb_acquire_fence(uint64_t f) { return f; }
void gpb_present_wait(uint64_t t) { num(11); num(t); clock_now += t % 5 ? 0 : 1300000; }
void gpb_set_frame(uint64_t f) { num(12); num(f); }
void gpb_set_present_origin_lower_left(int on) { (void)on; }
void gpb_set_queue_origin_lower_left(int on) { (void)on; }
void gpb_drain(void) {}
void gpb_prepare(void) {}
void gpb_queue_activate(uint64_t s) { (void)s; }
void gpb_sub_begin(void) {}
void gpb_sub_index(const uint64_t *h, int n) { (void)h; (void)n; }
void gpb_exec(const uint8_t *p) { (void)p; clock_now += 700000; cpu_now += 500000; }
void gpb_exec_rest(const uint64_t *h, int n) { (void)h; (void)n; }
uint64_t gpb_sub_commit(void) { return 1; }
void dm_fs_time(uint64_t *a, uint64_t *b, uint64_t *c) { *a = made.open_ns; *b = made.read_ns; *c = made.read_bytes; }
int dm_guest_wait_take(uint64_t *a, uint64_t *b, uint64_t *c, uint64_t *d, char *what, size_t n) {
    if (made.wait % 4 == 0) return 0;
    *a = made.wait; *b = made.wait_max; *c = made.sleep; *d = made.native; snprintf(what, n, "%s", made.wait % 4 == 1 ? "mutex main+0x1234" : ""); return 1;
}
// what the player and the host set
static int target, target_number, engine = 1, engine_floor, limit_step, hold60;
int dm_fps_target(void) { return target; }
int dm_fps_target_gen(void) { return target_number; }
int dm_fps_lock_engine(void) { return engine; }
int dm_fps_lock_floor(void) { return engine_floor; }
int dm_fps_limit_step(void) { return limit_step; }
int dm_fps_hold60(void) { return hold60; }
#ifndef NEW
// the frame step and the pace in C, as they were before rt-scheduler (put in by generate.py), under the names nvn_present.c calls
OLD_RULES
_Static_assert(sizeof(nvn_fstep) == sizeof(PnFrameStep) && offsetof(nvn_fstep, cref) == offsetof(PnFrameStep, cref) && offsetof(nvn_fstep, failed) == offsetof(PnFrameStep, failed), "the same fields");
#define pn_sched_frame_step(s, ...) nvn_fstep_next((nvn_fstep *)(s), __VA_ARGS__)
#define pn_sched_frame_step_same_cost(s) nvn_fstep_same((const nvn_fstep *)(s))
bool pn_sched_frame_step_gpu_slowed(PnFrameStepGpu *g, double gpu, int k, int kmin, PnFrameProbe probe) {
    static nvn_fgpu of; int slowed = nvn_fstep_gpu_slowed(&of, gpu, k, kmin, probe);
    g->cur = of.cur; memcpy(g->ref_at, of.ref_at, sizeof g->ref_at); return slowed;
}
PnPresentPace pn_sched_present_pace(uint64_t beat, uint64_t now, uint64_t period) { nvn_pacer p = {beat}; uint64_t wait = nvn_pace(&p, now, period); return (PnPresentPace){.slot = now + wait, .beat = p.target}; }
#endif
