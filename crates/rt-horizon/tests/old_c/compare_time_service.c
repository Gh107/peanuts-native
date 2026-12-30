// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/time.rs against the C it was ported from (services.h): random calls of every hook in every kind of run (a custom time, an offset, a fixed time, a
// value that is none, several time zones) on clocks that sleep, step and go back; and, on both sides, what the clocks must do on a phone that sleeps and restarts (GitHub
// issue #329). Built and run by tests/test_services_old_c.py.
#include "services.h"
void *guest_sym(const char *name) { TRACE("<sym %s>", name); abort(); }   // no module is asked here
#include <pthread.h>
#include <sys/mman.h>
#include "../../../../archive/c-reference/engine/host/hle_time.c"
extern const hle_force_ent pn_hle_time_force[29];

// The host's clocks: seconds the test sets (real time) and moves (monotonic: stops while the phone sleeps, starts again at a restart; boot time: counts sleep, starts again at a
// restart), and nanoseconds within the second
static int64_t g_rt = 1795251429, g_mono = 31523, g_boot = 31523, g_rt_sub, g_mono_sub;
uint64_t plat_clock_ns(clockid_t c) {
    if (c == CLOCK_REALTIME) return (uint64_t)g_rt * 1000000000ull + (uint64_t)g_rt_sub;
    return (uint64_t)(c == CLOCK_BOOTTIME ? g_boot : g_mono) * 1000000000ull + (uint64_t)g_mono_sub;
}
void guest_clock_read_wait(void) { TRACE("<read wait>"); }
uint64_t guest_ns(void) { return (uint64_t)g_mono * 1000000000ull + (uint64_t)g_mono_sub; }

static struct {
    Result (*snap)(uint8_t *), (*adjustable)(uint8_t *), (*steady)(void *), (*steady_fn)(void *), (*user)(int64_t *), (*user_adjustable)(int64_t *), (*context)(void *);
    unsigned (*span)(int64_t *, const uint8_t *, const uint8_t *); int64_t (*change)(const uint8_t *, const uint8_t *), (*now)(void), (*to_time_t)(const int64_t *), (*from_utc)(const CalendarTime *);
    int (*real)(int64_t *), (*real_adjustable)(int64_t *), (*mono)(int64_t *), (*initialized)(void), (*claim)(void *, const void *, const void *, int64_t, const void *);
    Result (*init)(void), (*calendar)(CalendarTime *, CalendarAdditionalInfo *, const int64_t *), (*calendar_rule)(CalendarTime *, CalendarAdditionalInfo *, const int64_t *, const void *), (*rule)(void *, const char *);
    Result (*posix)(int *, int64_t *, int, const CalendarTime *), (*posix_rule)(int *, int64_t *, int, const CalendarTime *, const void *); unsigned (*accurate)(void); void (*adjust[2])(void);
    struct tm *(*local)(const int64_t *), *(*local_r)(const int64_t *, struct tm *); int64_t (*make)(struct tm *);
} t;
#define TAKE(to, name) (to) = (__typeof__(to))hook(name)
#define NN "_ZN2nn4time"
static void begin(int rust) {
    is_rust = rust;
    TAKE(t.init, NN "10InitializeEv"); TAKE(t.initialized, NN "13IsInitializedEv"); TAKE(t.steady, NN "19StandardSteadyClock19GetCurrentTimePointEPNS0_20SteadyClockTimePointE");
    TAKE(t.steady_fn, NN "38GetStandardSteadyClockCurrentTimePointEPNS0_20SteadyClockTimePointE"); TAKE(t.user, NN "23StandardUserSystemClock14GetCurrentTimeEPNS0_9PosixTimeE");
    TAKE(t.user_adjustable, NN "25AdjustableUserSystemClock14GetCurrentTimeEPNS0_9PosixTimeE"); TAKE(t.adjust[0], NN "25AdjustableUserSystemClock6AdjustEv"); TAKE(t.adjust[1], NN "28AdjustableNetworkSystemClock6AdjustEv");
    TAKE(t.real, NN "41GetStandardUserSystemClockCurrentTimespecEP8timespec"); TAKE(t.real_adjustable, NN "43GetAdjustableUserSystemClockCurrentTimespecEP8timespec");
    TAKE(t.mono, NN "37GetStandardSteadyClockCurrentTimespecEP8timespec"); TAKE(t.context, NN "23StandardUserSystemClock21GetSystemClockContextEPNS0_18SystemClockContextE");
    TAKE(t.now, NN "23StandardUserSystemClock3nowEv"); TAKE(t.to_time_t, NN "23StandardUserSystemClock9to_time_tERKNSt3__16chrono10time_pointINS0_17SystemClockTraitsENS3_8durationIlNS2_5ratioILl1ELl1EEEEEEE");
    TAKE(t.calendar, NN "14ToCalendarTimeEPNS0_12CalendarTimeEPNS0_22CalendarAdditionalInfoERKNS0_9PosixTimeE"); TAKE(t.rule, NN "16LoadTimeZoneRuleEPNS0_12TimeZoneRuleERKNS0_12LocationNameE");
    TAKE(t.calendar_rule, NN "14ToCalendarTimeEPNS0_12CalendarTimeEPNS0_22CalendarAdditionalInfoERKNS0_9PosixTimeERKNS0_12TimeZoneRuleE"); TAKE(t.accurate, NN "26StandardNetworkSystemClock20IsAccuracySufficientEv");
    TAKE(t.snap, NN "13ClockSnapshot29CreateWithStandardSystemClockEPS1_"); TAKE(t.adjustable, NN "13ClockSnapshot31CreateWithAdjustableSystemClockEPS1_");
    TAKE(t.span, NN "20CalculateSpanBetweenEPNS_8TimeSpanERKNS0_13ClockSnapshotES5_"); TAKE(t.change, NN "48CalculateStandardUserSystemClockDifferenceByUserERKNS0_13ClockSnapshotES3_");
    TAKE(t.posix, NN "11ToPosixTimeEPiPNS0_9PosixTimeEiRKNS0_12CalendarTimeE"); TAKE(t.posix_rule, NN "11ToPosixTimeEPiPNS0_9PosixTimeEiRKNS0_12CalendarTimeERKNS0_12TimeZoneRuleE");
    TAKE(t.from_utc, NN "18ToPosixTimeFromUtcERKNS0_12CalendarTimeE"); TAKE(t.local, "localtime"); TAKE(t.local_r, "localtime_r"); TAKE(t.make, "mktime");
    TAKE(t.claim, NN "39ClaimPeriodicBenefitWithUserSystemClockEPNS0_27PeriodicBenefitClaimContextERKNS0_13ClockSnapshotERKNS_8TimeSpanES8_PKNS0_25CheckCalendarTimeCallbackE");
}

// ---------- Random calls ----------
typedef struct { const char *time, *offset, *fixed, *zone, *says; } kind_of_run;
static int64_t some_time(void) {   // mostly of this century, some at the ends of what a calendar holds
    static const int64_t ends[] = {0, -1, INT64_MAX, INT64_MIN, 67767976233532799ll, 67768040609740800ll, -67768100567971200ll, 1700000000, 951782400};
    return !R(12) ? PICK(ends) : !R(4) ? (int64_t)(rnd() << 8) >> (8 + R(40)) : (int64_t)(rnd() % 4102444800ull);
}
static void tm_line(const struct tm *m) {
    if (!m) { TRACE("no tm\n"); return; }
    TRACE("%d %d %d %d %d %d %d %d %d %ld %s\n", m->tm_year, m->tm_mon, m->tm_mday, m->tm_hour, m->tm_min, m->tm_sec, m->tm_wday, m->tm_yday, m->tm_isdst, m->tm_gmtoff, m->tm_zone ? m->tm_zone : "-");
}
static void random_calls(int rust, const void *arg) {
    const kind_of_run *k = arg;
    env("DM_TIME", k->time); env("DM_TIME_OFFSET", k->offset); env("DM_FIXED_TIME", k->fixed); env("TZ", k->zone); tzset(); begin(rust);
    static _Alignas(16) uint8_t s[6][0xf0]; int64_t v[2]; uint8_t b[0x40];
    for (int step = 0; step < 4000; step++) {
        switch (R(12)) {   // the clocks between two calls
            case 0: { int64_t sleep = R(90000); g_rt += sleep; g_boot += sleep; } break;
            case 1: g_rt += R(4000) - 2000; break;                     // the phone's clock corrected
            case 2: g_rt_sub = R(1000000000); break;
            case 3: g_mono++; g_boot++; g_rt++; break;
            default: { int64_t ns = R(1000000000); g_mono_sub += ns; if (g_mono_sub >= 1000000000) { g_mono_sub -= 1000000000; g_mono++; g_boot++; } }
        }
        memset(b, 0x77, sizeof b); memset(v, 0x77, sizeof v);
        uint8_t *a = s[R(6)], *c = s[R(6)]; int what = R(26);
        TRACE("%d: ", what);
        switch (what) {
            case 0: TRACE("%x %d %x\n", t.init(), t.initialized(), t.accurate()); t.adjust[0](); t.adjust[1](); break;
            case 1: t.steady(b); dump("steady", b, sizeof b); break;
            case 2: t.steady_fn(b); dump("steady", b, sizeof b); break;
            case 3: { Result r = t.user(v); TRACE("%x %lld\n", r, (long long)v[0]); } break;
            case 4: { Result r = t.user_adjustable(v); TRACE("%x %lld %lld\n", r, (long long)v[0], (long long)t.now()); } break;
            case 5: { int r = t.real(v); TRACE("%d %lld %lld\n", r, (long long)v[0], (long long)v[1]); } break;
            case 6: { int r = t.real_adjustable(v); TRACE("%d %lld %lld\n", r, (long long)v[0], (long long)v[1]); } break;
            case 7: { int r = t.mono(v); TRACE("%d %lld %lld\n", r, (long long)v[0], (long long)v[1]); } break;
            case 8: { Result r = t.context(b); TRACE("%x", r); dump("", b, sizeof b); } break;
            case 9: { int64_t x = some_time(); TRACE("%lld\n", (long long)t.to_time_t(&x)); } break;
            case 10: case 11: case 12: {
                int64_t x = some_time(); int no = R(6); CalendarTime *ct = no == 0 ? NULL : (void *)b; CalendarAdditionalInfo *ai = no == 1 ? NULL : (void *)(b + 8);
                Result r = R(3) ? t.calendar(ct, ai, &x) : t.calendar_rule(ct, ai, &x, "rule"); TRACE("%lld %x", (long long)x, r); dump("", b, sizeof b); } break;
            case 13: case 14: case 15: {
                CalendarTime ct; for (size_t i = 0; i < sizeof ct; i++) ((uint8_t *)&ct)[i] = (uint8_t)rnd();
                if (R(6)) ct = (CalendarTime){(int16_t)(1960 + R(140)), (int8_t)(1 + R(12)), (int8_t)(1 + R(31)), (int8_t)R(24), (int8_t)R(60), (int8_t)R(60), 0};
                int n = R(4) - 1, no = R(6), count = -7; Result r = (R(3) ? t.posix : (Result (*)(int *, int64_t *, int, const CalendarTime *))t.posix_rule)(no == 0 ? NULL : &count, no == 1 ? NULL : v, n, &ct);
                TRACE("%x %d %lld %lld %lld\n", r, count, (long long)v[0], (long long)v[1], (long long)t.from_utc(&ct)); } break;
            case 16: case 17: { memset(a, 0x5a, 0xf0); Result r = (R(2) ? t.snap : t.adjustable)(a); TRACE("%x", r); dump("", a, 0xf0); } break;
            case 18: { int at = (int[]){0x00, 0x08, 0x10, 0x20, 0x48, 0x90, 0x98, 0xcc}[R(8)]; int64_t x = R(3) ? R(100000) : (int64_t)rnd() << 7; memcpy(a + at, &x, at == 0xcc ? 1 : 8); TRACE("edited\n"); } break;
            case 19: memcpy(a, c, 0xd0); TRACE("copied\n"); break;
            case 20: case 21: { unsigned r = t.span(v, a, c); TRACE("%u %lld\n", r, (long long)v[0]); } break;
            case 22: TRACE("%lld\n", (long long)t.change(a, c)); break;
            case 23: { int64_t x = some_time(); struct tm m; memset(&m, 0, sizeof m); tm_line(t.local(&x)); tm_line(t.local_r(&x, &m)); } break;
            case 24: { struct tm m = {.tm_year = R(200), .tm_mon = R(30) - 9, .tm_mday = R(60) - 20, .tm_hour = R(50) - 20, .tm_min = R(120) - 30, .tm_sec = R(90), .tm_isdst = R(3) - 1}; TRACE("%lld ", (long long)t.make(&m)); tm_line(&m); } break;
            case 25: { static const char *const zones[] = {"Europe/Berlin", "", "a name that is longer than the thirty-six bytes of a LocationName", NULL}; TRACE("%x %d\n", t.rule(b, PICK(zones)), t.claim(b, a, v, 5, NULL)); } break;
        }
    }
}

// ---------- What must hold ----------
static int64_t get64(const uint8_t *s, int off) { int64_t v; memcpy(&v, s + off, 8); return v; }
static void put64(uint8_t *s, int off, int64_t v) { memcpy(s + off, &v, 8); }
static uint8_t *snap; static int64_t rt0 = 1795251429;
static void game_run(int64_t rt, int64_t mono, const char *name, const char *value, uint8_t *out) {   // one run of the game: a process with the clocks at rt / mono; it takes a snapshot
    fflush(stderr); pid_t p = fork();
    if (!p) { g_rt = rt; g_mono = g_boot = mono; if (name) env(name, value); _exit(t.adjustable(out) != RES_OK); }
    int st = 0; waitpid(p, &st, 0);
    CHECK(WIFEXITED(st) && !WEXITSTATUS(st), "a run at %lld took its snapshot", (long long)rt);
}
static int64_t span_s(const uint8_t *a, const uint8_t *b) { int64_t ns = -1; CHECK(t.span(&ns, a, b) == 1, "a known span"); return ns / 1000000000; }
static void *first_read(void *out) { *(int64_t *)out = t.now(); return NULL; }
static void a_phone(int rust, const void *arg) {
    (void)arg; begin(rust); env("TZ", "UTC"); tzset();
    snap = mmap(NULL, 0x1000, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    uint8_t *a = snap, *b = snap + 0x100, *c = snap + 0x200, *x = snap + 0x300, *y = snap + 0x400, *z = snap + 0x500;
    // played, the phone slept 7 h 50 min and was used 10 min, played again; then it restarted
    game_run(rt0, 31523, NULL, NULL, a); game_run(rt0 + 8 * 3600, 31523 + 600, NULL, NULL, b); game_run(rt0 + 9 * 3600, 40, NULL, NULL, c);
    CHECK(!memcmp(a + 0x98, "dmhost-steady-02", 16) && !memcmp(a + 0x10, "dmhost-steady-02", 16), "both time points are of the host's steady clock");
    CHECK(t.change(a, b) == 0 && span_s(a, b) == 8 * 3600 && get64(b, 0x40) - get64(a, 0x40) == 8 * 3600, "a sleep between two runs is time that passed, not a user clock change");
    CHECK(t.change(b, c) == 0 && span_s(b, c) == 3600, "a restart neither");
    // a custom time is the user setting the clock
    game_run(rt0 + 10 * 3600, 900, "DM_TIME_OFFSET", "7200", b);
    CHECK(t.change(c, b) == 7200ll * 1000000000 && get64(b, 0x40) == rt0 + 10 * 3600 + 7200, "DM_TIME_OFFSET is a user clock change of its size");
    game_run(rt0 + 10 * 3600, 900, "DM_TIME", "2026-11-22T12:00", a);
    CHECK(get64(a, 0x40) == 1795348800 && t.change(c, a) == (1795348800ll - (rt0 + 10 * 3600)) * 1000000000, "DM_TIME starts the user clock at its time");
    // a save from the monotonic steady clock
    memcpy(a, c, 0xd0); memcpy(a + 0x98, "dmhost-steady-01", 16); memcpy(a + 0x10, "dmhost-steady-01", 16); put64(a, 0x90, 31723); put64(a, 0x08, 31523);
    int64_t keep = 0x1234; CHECK(t.span(&keep, a, c) == 0 && keep == 0x1234 && t.change(a, c) == 0, "a span to the old steady clock is unknown, and no user clock change");
    put64(a, 0x48, 1000); memcpy(b, c, 0xd0); put64(b, 0x48, 1600); CHECK(span_s(a, b) == 600, "with network times it comes from them");
    game_run(1795400000, 77, NULL, NULL, a); CHECK(get64(a, 0x40) == get64(a, 0x00) + get64(a, 0x90), "user time = context offset + steady time point");
    game_run(1795400000, 77, "DM_FIXED_TIME", "1700000000", b);
    const CalendarTime *cal = (const CalendarTime *)(b + 0x50);
    CHECK(get64(b, 0x40) == 1700000000 && cal->year == 2023 && cal->month == 11 && cal->day == 14 && cal->hour == 22 && cal->minute == 13 && cal->second == 20 && !strcmp((char *)b + 0xa8, "UTC"), "DM_FIXED_TIME");
    // the clocks at other points within the second
    g_rt = 1795400000; g_rt_sub = 900000000; g_mono_sub = 100000000; game_run(g_rt, 31523, NULL, NULL, a);
    g_rt_sub = 200000000; g_mono_sub = 400000000; game_run(1795400101, 31623, NULL, NULL, b);
    CHECK(t.change(a, b) == 0, "the clocks' phases within the second are no user clock change");
    g_rt_sub = g_mono_sub = 0;
    // eight threads' first reads
    pid_t p = fork();
    if (!p) {
        env("DM_TIME_OFFSET", "3600"); g_rt = 1795600000; pthread_t th[8]; int64_t got[8]; int bad = 0;
        for (int i = 0; i < 8; i++) pthread_create(&th[i], NULL, first_read, &got[i]);
        for (int i = 0; i < 8; i++) { pthread_join(th[i], NULL); bad |= got[i] != 1795600000 + 3600; }
        _exit(bad);
    }
    int st = 0; waitpid(p, &st, 0);
    CHECK(WIFEXITED(st) && !WEXITSTATUS(st), "eight threads' first reads all carry DM_TIME_OFFSET");
    // within one run: asleep for 3 h, then the phone's clock corrected 10 minutes back and 20 minutes forward
    g_rt = 1795500000; g_mono = g_boot = 9000;
    p = fork();
    if (!p) {
        t.adjustable(x); g_rt += 3 * 3600; g_boot += 3 * 3600; t.adjustable(y);
        CHECK(t.change(x, y) == 0 && span_s(x, y) == 3 * 3600 && get64(x, 0x08) != get64(y, 0x08) && get64(x, 0x00) == get64(y, 0x00), "a sleep within a run makes the context again, at the same offset");
        g_rt += 5 - 600; g_mono += 5; g_boot += 5; t.adjustable(x);
        CHECK(span_s(y, x) == 5 && t.change(y, x) == 0 && get64(x, 0x40) - get64(y, 0x40) == 5, "the clock set back: the 5 s that passed");
        g_rt += 5 + 1200; g_mono += 5; g_boot += 5; t.adjustable(z);
        CHECK(span_s(x, z) == 5 && t.change(x, z) == 0 && get64(z, 0x40) - get64(x, 0x40) == 5, "the clock set forward: the same");
        _exit(0);
    }
    waitpid(p, &st, 0); CHECK(WIFEXITED(st) && !WEXITSTATUS(st), "one run with a sleep and two corrections");
    dump("last", z, 0xd0);
    CHECK(z[0xcd] == 2 && t.snap(z) == RES_OK && z[0xcd] == 1, "the snapshots' types");   // (the first reading of this process: the runs above are others)
}

int main(void) {
    same_table(pn_hle_time_force, sizeof pn_hle_time_force);
    static const kind_of_run runs[] = {
        {.zone = "UTC", .says = "ToCalendarTime: first conversion "}, {.zone = "Europe/Berlin", .says = "new user clock context"}, {.zone = "America/St_Johns", .offset = "7200", .says = "runs +7200 s off"},
        {.zone = "Asia/Kolkata", .time = "2026-11-22T12:00", .says = "DM_TIME=2026-11-22T12:00: the user clock starts there"}, {.zone = "Europe/Berlin", .time = "2027-07-01T03:04:05", .says = "(epoch 1814403845, local time)"},
        {.zone = "UTC", .time = "2026-11-22 12:00", .says = "[RED] DM_TIME=2026-11-22 12:00: want"}, {.zone = "UTC", .time = "2026-11-22T12:00", .offset = "-0x10", .says = "DM_TIME_OFFSET=-16: "},
        {.zone = "UTC", .fixed = "1700000000", .offset = "5", .says = "DM_FIXED_TIME=1700000000: "}, {.zone = "Europe/Berlin", .fixed = "-2"}, {.zone = "UTC", .fixed = "", .offset = "", .time = ""}, {.zone = "<+0330>-3:30"}, {.zone = "nonsense"}};
    for (size_t i = 0; i < sizeof runs / sizeof *runs; i++) for (int k = 0; k < 3; k++) {
        rng = 88172645463325252ull + i * 1009 + (uint64_t)k * 977; same_trace(runs[i].zone, random_calls, &runs[i], runs[i].says ? runs[i].says : "", 0);
    }
    same_trace("a phone that sleeps and restarts", a_phone, NULL, "last ", 0);
    return done("time");
}
