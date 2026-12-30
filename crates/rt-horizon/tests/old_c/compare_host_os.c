// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os.rs against the C it was ported from (old_host_os.h): the object table with colliding, deleted and odd keys; the clocks on a made-up time source
// through freezes, presents and DM_DETCLOCK; the entropy; the game's environment; the suspended application and the waiting clock reads with real threads. The new side's getentropy,
// csrng and getenv are taken from the sections the loader reads, so a missing registration fails here. Built and run by tests/test_host_os_old_c.py.
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include "same_trace.h"
#include "pn_horizon.h"
#include "pn_engine_config.h"
#if defined(__APPLE__)
#include <mach-o/dyld.h>
#include <mach-o/getsect.h>
#endif

// ---------- The host's side ----------
typedef struct { uint32_t numer, denom; } plat_timebase_t;
typedef struct { const char *name; void *fn; } hle_ent;
typedef struct { const char *name; void *fn; const char *why; } hle_force_ent;
#define LOG(fmt, ...) ((void)fprintf(stderr, "[dm] " fmt "\n", ##__VA_ARGS__))
#define die(...) do { LOG("FATAL " __VA_ARGS__); abort(); } while (0)
static __thread _Atomic int dm_host_work;
static __thread int guest_thread;
static _Atomic uint64_t ticks; static uint64_t tick_step; static plat_timebase_t base = {1, 1};
static int ounce, sdk_getenv_from; static const char *profile_env = "";
#define DM_GAME_ENV profile_env
#define pn_env_get pn_rt_env_get
int pn_in_host_work(void) { return dm_host_work; }
int dm_is_guest_thread(void) { return guest_thread; }
uint64_t plat_abs_time(void) { return atomic_fetch_add(&ticks, tick_step); }   // each call moves it: one more or one less shows
void plat_timebase(plat_timebase_t *tb) { *tb = base; }
void crash_watch_frame(void) { TRACE("watch "); }
void dm_guest_clock_advanced(void) { TRACE("advanced "); }
int dm_sdk_ounce(void) { return ounce; }
static uint32_t random_words = 0x1234567;
uint32_t arc4random(void) { return random_words = random_words * 1664525u + 1013904223u; }   // the system's, but the same for both
void arc4random_buf(void *to, size_t n) { TRACE("buf %zu ", n); for (size_t i = 0; i < n; i++) ((uint8_t *)to)[i] = (uint8_t)(arc4random() >> 24); }
static char *sdk_getenv(const char *name) { static char v[] = "the sdk's"; TRACE("sdk(%s) ", name ? name : "null"); return name && !strcmp(name, "SDK") ? v : NULL; }
void *guest_sym(const char *name) { static int asked; TRACE("sym(%s) ", name); return asked++ >= sdk_getenv_from ? (void *)sdk_getenv : NULL; }

#if defined(__APPLE__)
static const void *plat_table(const char *name, unsigned long *size) { return getsectiondata((const struct mach_header_64 *)_dyld_get_image_header(0), "__DATA", name, size); }
#else
#define TABLE(n) extern const char __start_##n[] __attribute__((weak)), __stop_##n[] __attribute__((weak));   // as plat_android.c
TABLE(swhle) TABLE(swforce)
static const void *plat_table(const char *name, unsigned long *size) {
    const char *b = __start_swhle, *e = __stop_swhle;
    if (!strcmp(name, "swforce")) { b = __start_swforce; e = __stop_swforce; }
    *size = b && e > b ? (unsigned long)(e - b) : 0;
    return *size ? b : NULL;
}
#endif

#define HLE(mangled, ret, cname, ...) static ret cname(__VA_ARGS__); static const hle_ent hle_ent_##cname = {mangled, (void *)cname}; static ret cname(__VA_ARGS__)
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__); static const hle_force_ent hle_force_##cname = {mangled, (void *)cname, why}; static ret cname(__VA_ARGS__)
#include "old_host_os.h"

// ---------- The new side, by the names of dm.h ----------
uint64_t now_ns(void), guest_ns(void), guest_ticks(void), dm_guest_frame(void), dm_entropy64(void);
uint64_t guest_ticks_given(void);
void pn_guest_clock_reads(uint64_t *count, uint64_t *history);
void *objmap_get(const void *), objmap_put(const void *, void *), *objmap_del(const void *);
void guest_clock_read_wait(void), guest_clock_freeze_for(int, int), guest_clock_freeze(int), dm_guest_frame_tick(void), dm_guest_suspend(int), dm_guest_suspend_wait(void);
int dm_detclock_enabled(void), dm_guest_suspended(void);
typedef struct {
    uint64_t (*now)(void), (*ns)(void), (*ticks)(void), (*frame)(void), (*entropy)(void);
    void *(*get)(const void *), (*put)(const void *, void *), *(*del)(const void *);
    void (*read_wait)(void), (*freeze_for)(int, int), (*freeze)(int), (*tick)(void), (*suspend)(int), (*suspend_wait)(void);
    int (*det)(void), (*suspended)(void);
    int (*getentropy)(void *, size_t); void (*csrng)(void *, size_t); char *(*getenv)(const char *);
} api;
static const api old_api = {old_now_ns, old_guest_ns, old_guest_ticks, old_dm_guest_frame, old_dm_entropy64, old_objmap_get, old_objmap_put, old_objmap_del, old_guest_clock_read_wait,
    old_guest_clock_freeze_for, old_guest_clock_freeze, old_dm_guest_frame_tick, old_dm_guest_suspend, old_dm_guest_suspend_wait, old_dm_detclock_enabled, old_dm_guest_suspended,
    g_getentropy, g_csrng_bytes, g_getenv};
static const hle_force_ent *force(const char *name) {   // as loader.c: a name once, among the other takeovers of rt-horizon
    unsigned long size; const hle_force_ent *t = plat_table("swforce", &size), *hit = NULL;
    if (!t || size % sizeof *t) die("%lu bytes of forced takeovers", t ? size : 0);
    for (size_t i = 0; i < size / sizeof *t; i++) if (!strcmp(t[i].name, name)) { if (hit) die("%s twice", name); hit = &t[i]; }
    if (!hit) die("%s is not registered", name);
    return hit;
}
static api rust_api(void) {
    pn_hz_host_os_init(profile_env, 0, "", "");
    unsigned long size; const hle_ent *t = plat_table("swhle", &size);
    if (!t || size != sizeof *t || strcmp(t->name, hle_ent_g_getentropy.name)) die("getentropy is not registered");
    const hle_force_ent *csrng = force(hle_force_g_csrng_bytes.name), *env = force("getenv");
    if (strcmp(csrng->why, hle_force_g_csrng_bytes.why) || strcmp(env->why, hle_force_g_getenv.why)) die("another reason");
    return (api){now_ns, guest_ns, guest_ticks, dm_guest_frame, dm_entropy64, objmap_get, objmap_put, objmap_del, guest_clock_read_wait, guest_clock_freeze_for, guest_clock_freeze,
        dm_guest_frame_tick, dm_guest_suspend, dm_guest_suspend_wait, dm_detclock_enabled, dm_guest_suspended,
        (int (*)(void *, size_t))t->fn, (void (*)(void *, size_t))csrng->fn, (char *(*)(const char *))env->fn};
}
typedef struct { const char *det, *env, *profile; uint64_t start, step; plat_timebase_t base; int ounce, sdk_from; } setup;
static api begin(int rust, const setup *s) {
    unsetenv("DM_DETCLOCK"); unsetenv("DM_GAME_ENV");
    if (s->det) setenv("DM_DETCLOCK", s->det, 1);
    if (s->env) setenv("DM_GAME_ENV", s->env, 1);
    profile_env = s->profile ? s->profile : "";
    ticks = s->start; tick_step = s->step; ounce = s->ounce; sdk_getenv_from = s->sdk_from;
    if (s->base.denom) base = s->base;
    return rust ? rust_api() : old_api;
}

// ---------- The scripts ----------
static void table(int rust, const void *arg) {
    api a = begin(rust, arg);
    enum { KEYS = 400 }; static const void *key[KEYS]; int n = 0;
    key[n++] = NULL; key[n++] = (void *)1;   // the marks of a free and a deleted slot
    // keys of three places (the table's last one too, so that they go on at its start), then any
    const unsigned place[3] = {OM_SIZE - 1, 77, 80};
    for (uint64_t k = 0x4000000000ull; n < 60; k += 16) for (int p = 0; p < 3; p++) if (om_h((void *)k) == place[p]) { key[n++] = (void *)k; break; }
    while (n < KEYS) key[n++] = (void *)(uintptr_t)(rnd() << 4);
    for (int i = 0; i < 20000; i++) {
        const void *k = key[rnd() % (i % 2000 < 1000 ? 60 : KEYS)]; unsigned what = rnd() % 8;
        if (what < 3) { a.put(k, (void *)(uintptr_t)(i + 1)); TRACE("+"); }
        else if (what < 5) TRACE("-%p", a.del(k));
        else TRACE("=%p", a.get(k));
    }
    for (int i = 0; i < KEYS; i++) TRACE("\n%p", a.get(key[i]));
}
static void clocks(int rust, const void *arg) {
    setenv("DM_YIELD_CLOCK", "1", 1);
    api a = begin(rust, arg); int background = 0;
    uint64_t expected = 0, history[4] = {0};
    TRACE("%d %d ", a.det(), a.suspended());
    for (int i = 0; i < 6000; i++) {
        atomic_fetch_add(&ticks, rnd() % 5000);
        unsigned what = rnd() % 16;
        if (what < 3) { int r = rnd() % 3, on = rnd() % 2 ? 1 + (int)(rnd() % 3) : 0; if (r == 1) background = on; a.freeze_for(r, on); TRACE("f%d%d", r, on); }
        else if (what == 3) { int on = rnd() % 2; a.freeze(on); TRACE("f%d", on); }
        else if (what == 4 && i > 500) { a.tick(); TRACE("t%llu", (unsigned long long)a.frame()); }
        else if (what == 5) TRACE("n%llu", (unsigned long long)a.now());
        else if (what == 6) TRACE("d%d", a.det());
        else if (what == 7) TRACE("e%llu", (unsigned long long)a.entropy());
        else if (what == 8) { dm_host_work = background != 0; a.read_wait(); dm_host_work = 0; TRACE("r"); }   // host work reads the frozen clock
        else if (what < 12) {
            uint64_t value = rust && (i & 1) ? guest_ticks_given() : a.ticks();
            if (rust) {
                uint64_t reads, actual[4];
                if (i & 1) history[expected++ & 3] = value;
                pn_guest_clock_reads(&reads, actual);
                if (reads != expected || memcmp(history, actual, sizeof history)) abort();
            }
            TRACE("c%llu", (unsigned long long)value);
        }
        else TRACE("g%llu", (unsigned long long)a.ns());
        TRACE(" ");
    }
}
static void entropy(int rust, const void *arg) {
    api a = begin(rust, arg); uint8_t b[64];
    for (int i = 0; i < 2100; i++) TRACE("%016llx\n", (unsigned long long)a.entropy());
    for (size_t n = 0; n <= 25; n++) for (int k = 0; k < 2; k++) {
        memset(b, 0xee, sizeof b);
        if (k) a.csrng(b + 3, n); else TRACE("%d ", a.getentropy(b + 3, n));
        for (size_t i = 0; i < n + 6; i++) TRACE("%02x", b[i]);   // and nothing before or after it
        TRACE("\n");
    }
}
static void environment(int rust, const void *arg) {
    static const char *const names[] = {"A", "B", "AB", "", NULL, "X", "X=y", "=", "noeq", "SDK", "a", "LONG_NAME", "A=1", "\xc3\xa9"};
    enum { N = sizeof names / sizeof *names };
    api a = begin(rust, arg); const char *first[N];
    for (int round = 0; round < 3; round++) for (int i = 0; i < N; i++) {
        char name[32]; if (names[i]) strcpy(name, names[i]);   // the game's buffer, which it reuses
        const char *v = a.getenv(names[i] ? name : NULL);
        memset(name, 'z', sizeof name);
        TRACE("%s -> %s\n", names[i] ? names[i] : "null", v ? v : "null");
        if (!round) first[i] = v;
        else if (round == 2 && first[i] && strcmp(first[i], "the sdk's") && first[i] != v) TRACE("another address\n");
        pn_rt_env_refresh();   // the values outlive the environment they came from
    }
}

enum { GUESTS = 6 };
static const api *shared; static _Atomic int stop, waiting_reads; static _Atomic long passes[GUESTS + 2];
static void *worker(void *arg) {
    int i = (int)(intptr_t)arg;
    guest_thread = i != GUESTS; dm_host_work = i == GUESTS + 1;   // the last two: a host thread, and a guest thread inside host work
    while (!stop) { if (waiting_reads) shared->read_wait(); else shared->suspend_wait(); passes[i]++; usleep(200); }
    return NULL;
}
enum { ALL = 0xff, HOST = 0xc0, HOST_WORK = 0x80 };   // the threads that should go on, a bit each
static void moving(const char *when, unsigned want) {   // which threads go on: 50 ms for one that should not, up to 10 s for those that should
    usleep(30000); long was[GUESTS + 2]; for (int i = 0; i < GUESTS + 2; i++) was[i] = passes[i];
    usleep(50000);
    for (int left = 10000, all = 0; left && !all; left--) { all = 1; for (int i = 0; i < GUESTS + 2; i++) all &= !(want >> i & 1) || passes[i] != was[i]; if (!all) usleep(1000); }
    TRACE("%s:", when);
    for (int i = 0; i < GUESTS + 2; i++) TRACE(" %d", passes[i] != was[i]);
    TRACE("\n");
}
static void threads(int rust, const void *arg) {
    static api a; a = begin(rust, arg); shared = &a; pthread_t t[GUESTS + 2];
    for (int i = 0; i < GUESTS + 2; i++) if (pthread_create(&t[i], NULL, worker, (void *)(intptr_t)i)) _exit(3);
    moving("running", ALL);
    a.suspend(1); TRACE("%d\n", a.suspended()); moving("suspended", HOST);
    a.suspend(2); moving("suspended again", HOST); a.suspend(0); TRACE("%d\n", a.suspended()); moving("resumed", ALL);
    for (int i = 0; i < 300; i++) { a.suspend(1); if (i % 3) usleep(rnd() % 300); a.suspend(0); }
    moving("after 300 short ones", ALL);
    waiting_reads = 1; moving("reads", ALL);
    a.freeze_for(2, 1); moving("keyboard", ALL); a.freeze_for(1, 1); moving("background too", HOST_WORK);
    a.freeze_for(2, 0); moving("background alone", HOST_WORK); a.freeze(1); a.freeze_for(1, 0); moving("held by the test driver", ALL); a.freeze(0);
    for (int i = 0; i < 300; i++) { a.freeze_for(1, 1); if (i % 3) usleep(rnd() % 300); a.freeze_for(1, 0); }
    moving("after 300 short ones", ALL);
    stop = 1; for (int i = 0; i < GUESTS + 2; i++) pthread_join(t[i], NULL);
    TRACE("done\n");
}

int main(void) {
    setup s = {0};
    same_trace("object table", table, &s, "", 0);
    static const plat_timebase_t bases[] = {{1, 1}, {125, 3}};
    static const char *const steps[] = {NULL, "0", "16666667", "0x10", "010", " 7", "-1", "abc", "", "1e3", "99999999999999999999999"};
    for (int i = 0; i < 11; i++) for (int k = 0; k < 4; k++) {
        s = (setup){.det = steps[i], .base = bases[k % 2], .ounce = k / 2, .step = 7, .start = k == 3 ? UINT64_MAX / 125 - 3000000 : 1000};   // the last: the product passes 64 bits
        same_trace(steps[i] ? steps[i] : "no DM_DETCLOCK", clocks, &s, i == 2 ? "[dm] DM_DETCLOCK: from the first present on" : "", 0);
        if (!k) same_trace("entropy", entropy, &s, i == 2 ? "[dm] DM_DETCLOCK: deterministic entropy call 2000" : i ? "" : "buf 5 ", 0);
    }
    static const char *const envs[] = {NULL, "", "A=1", "  A=1  B= X=y=z  noeq =v ", "A=1 A=2 AB=3", "AB=3 A=1\tB=2", "nothing here", "LONG_NAME=0123456789 \xc3\xa9=\xc3\xa8", "="};
    for (int e = 0; e < 9; e++) for (int p = 0; p < 9; p++) {
        s = (setup){.env = envs[e], .profile = envs[p], .sdk_from = (e + p) % 3};
        same_trace(envs[e] ? envs[e] : "the profile's game_env", environment, &s, e == 2 ? "[dm] game environment (DM_GAME_ENV): A=1" : !e && p == 2 ? "(game profile game_env): A=1" : "", 0);
    }
    s = (setup){.step = 7};
    same_trace("threads", threads, &s, "suspended: 0 0 0 0 0 0 1 1\n", 0);
    if (!failures) printf("host_os: %ld bytes of traces the same\n", traced_bytes);
    return failures != 0;
}
