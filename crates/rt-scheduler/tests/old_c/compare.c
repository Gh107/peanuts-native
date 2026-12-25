// SPDX-License-Identifier: GPL-3.0-only
// The waits of engine/host/hle_thread.c with crates/rt-scheduler/src/yield_wait.rs (new_yield_wait.h, cut from the file by the test) against the C they were
// (old_yield_wait.h): the same yields, spin wait passes and short timed waits on both, each with its own clock, and after every one the same calls in the same order
// (clock reads, sleeps, looks at the other threads), counters and state. Once for each form of DM_SPIN. It also fails when a state such as a paced wait was not
// reached. The old C compared a yield with the last two unless DM_SPIN had sites=, and sites= did not look at the guest's work in the run: the new side is told
// sites=0 where the switch does not name it, and the old one's sites= has that added (pn_sched_yield_moved). Built and run by tests/test_yield_wait_old_c.py.
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include "pn_scheduler.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) (rnd() % (n))

// ---- what the waits call: every call goes into the side's trace, a hash ----
typedef struct { uint64_t now, trace, sleeps, last_sleep, looks, reports; char log[8][160]; int nlog; } world;
static world wo, wn, *W;
static const char *spec;
static void event(char what, uint64_t v) { W->trace = (W->trace ^ (uint64_t)what ^ v << 8) * 0x100000001b3ull; }
static uint64_t test_now(void) { W->now += 7; event('t', W->now); return W->now; }
static int test_sleep(const struct timespec *ts) { W->last_sleep = (uint64_t)ts->tv_nsec; W->sleeps++; W->now += W->last_sleep; event('s', W->last_sleep); return 0; }
static int test_sched_yield(void) { W->now += 1000; event('y', 0); return 0; }
// The switch's lines are compared as a set: they are all logged at the first wait now, each at the first use of its part before
static void test_log(const char *line) {
    if (!strncmp(line, "yields of", 9)) return;   // new since
    if (strncmp(line, "DM_SPIN", 7)) { W->reports++; while (*line) event('l', (uint64_t)*line++); return; }
    for (int i = 0; i < W->nlog; i++) if (!strcmp(W->log[i], line)) return;
    if (W->nlog < 8) snprintf(W->log[W->nlog++], sizeof W->log[0], "%s", line);
}
#define LOG(...) do { char line_[400]; snprintf(line_, sizeof line_, __VA_ARGS__); test_log(line_); } while (0)
static const char *new_spec(void) {
    static char s[256];
    snprintf(s, sizeof s, "sites=0,%s", spec ? spec : "");
    return spec && strstr(spec, "sites=") ? spec : s;
}
#define pn_env_get(name) new_spec()
#define now_ns test_now
#define nanosleep(ts, rem) test_sleep(ts)
#define sched_yield test_sched_yield
#define clock_gettime(clock, ts) ((void)(ts), -1)
#define handoff_notify_unlocked(t) event('h', (uint64_t)(t)->sleeping)
#define pthread_mutex_lock(m) (W->looks++, event('G', 0))
#define pthread_mutex_unlock(m) event('g', 0)
#define pthread_getspecific(key) (&me_)
#define module_of(p) ((void)(p), (module_t *)0)
#define dm_detclock_enabled() 0
#define thr_runnable(t) ((t)->runs)
#define R_TIMEOUT 0xEA01
typedef struct { const char *name; } module_t;
#define THR_COMMON int started, exited, host_owned, runs, sleeping, ychk_idle; uint64_t nsvc, nyield, nbackoff, nspin, spin_site, ychk_ns; const char *spin_mod; _Atomic uint64_t ypoll_until

// ---- the waits as they are ----
typedef struct thr { THR_COMMON; struct thr *all; PnYieldWait ywait; unsigned handle; } thr_t;
static thr_t me_, other_, *g_all;
#include "new_yield_wait.h"
#undef pn_env_get
#define pn_env_get(name) (spec)

// ---- the waits as they were ----
#define thr old_thr
#define thr_t old_thr_t
#define me_ old_me
#define other_ old_other
#define g_all old_all
#define g_y_n old_y_n
#define g_y_bo old_y_bo
#define g_y_early old_y_early
#define g_y_paced old_y_paced
#define g_y_per old_y_per
#define g_y_rep old_y_rep
#define yield_sleep old_sleep
#define yield_others_idle old_others_idle
#define yield_report old_report
#define thr_yield old_yield
#define dm_spin_wait old_spin_wait
#define poll_wait_begin old_poll_begin
#define poll_wait_end old_poll_end
#undef PN_SCHED
#define PN_SCHED(call, fallback) (call)
#undef strlcpy
#define strlcpy(d, s, n) snprintf(d, n, "%s", s)
typedef struct thr {
    THR_COMMON; struct thr *all;
    uint64_t srun_svc, srun_t0, spin_ret, yrun_svc, yrun_t0, yrun_sig, yrun_sig2, poll_ret, yrun_t0_y, lw_sig, lw_end, lw_per[4], lw_paced; unsigned lw_n; PnYieldSites yrun_sites;
} thr_t;
static thr_t me_, other_, *g_all;
// DM_SPIN=sites= was in Rust already (yield_sites.rs): the last different yields, the newest first
static bool old_worked;   // a step of the run came after more than 3 µs of the guest's work
static uint64_t old_two, old_two_y;   // when the run, and the one a yield began, started by the last two yields alone
static void yield_learn(old_thr_t *me, uint64_t sig, uint64_t end);
static bool pn_sched_yield_moved(PnYieldSites *s, bool same_run, uint64_t sig, uint32_t sites) {
    bool further = sig != old_me.yrun_sig && sig != old_me.yrun_sig2;
    old_worked = same_run && (old_worked || W->now - old_me.poll_ret > 3000);
    uint32_t cap = sites > PN_YIELD_SITES ? PN_YIELD_SITES : sites, at = 0;
    if (!same_run) s->n = 0;
    while (at < s->n && s->sig[at] != sig) at++;
    bool known = at < s->n;
    if (!known && s->n < cap) s->n++;
    else if (!known) at = cap - 1;
    for (; at; at--) s->sig[at] = s->sig[at - 1];
    s->sig[0] = sig;
    bool moved = same_run && further && (!known || old_worked);
    old_me.yrun_t0_y = old_two_y;
    if (!same_run || moved) old_me.yrun_t0 = old_two, old_worked = false;   // what the caller learns from, before it starts the run again
    else if (further && old_two == old_two_y && old_me.poll_ret >= old_two + 1000000) yield_learn(&old_me, old_me.yrun_sig, old_me.poll_ret);
    if (!same_run || further) old_two = old_two_y = W->now;
    if (same_run && !moved) {
        old_me.yrun_t0_y = old_two_y;
        if (old_worked) old_me.yrun_t0 = old_two;
    }
    return moved;
}
#include "old_yield_wait.h"
#undef thr
#undef thr_t
#undef me_
#undef other_
#undef g_all
#undef g_y_n
#undef g_y_bo
#undef g_y_early
#undef g_y_paced
#undef g_y_per
#undef g_y_rep
#undef yield_sleep
#undef yield_others_idle
#undef yield_report
#undef thr_yield
#undef dm_spin_wait
#undef poll_wait_begin
#undef poll_wait_end

// ---- the comparison ----
#define BOTH(old, new) do { W = &wo; old; W = &wn; new; } while (0)
static long nf, steps;
enum { SLEEP, EARLY_SLEEP, NOT_IDLE, MOVED, PACED, SHORTENED, HELD, LEARNED, FORGOT, POLL_LONG, SPIN_YIELD, SPIN_SLEEP, COUNTS_WAITING, REPORT, BACK, WIDE_LEARN, N_SEEN };
static const char *names[] = {"a back-off sleep", "an early one", "a busy peer at 50 µs", "a yield that moved on", "a paced wait", "a shortened sleep", "a sleep held back at the deadline",
    "a learned period", "a period forgotten", "a lengthened timed wait", "a spin wait's sched_yield", "a spin wait's sleep", "a thread that counts as waiting", "a report", "a clock value that is earlier", "a period learned within a poll over three places"};
static uint64_t seen[N_SEEN];
static int same(void) {
    const PnYieldWait *w = &me_.ywait; const old_thr_t *o = &old_me;
    return wo.trace == wn.trace && wo.now == wn.now && o->nyield == me_.nyield && o->nbackoff == me_.nbackoff && o->nspin == me_.nspin && o->spin_site == me_.spin_site
        && o->ychk_ns == me_.ychk_ns && o->ychk_idle == me_.ychk_idle && o->ypoll_until == me_.ypoll_until
        && old_y_n == g_y_n && old_y_bo == g_y_bo && old_y_early == g_y_early && old_y_paced == g_y_paced && old_y_per == g_y_per && old_y_rep == g_y_rep
        && o->yrun_svc == w->svc && o->yrun_t0 == w->t0 && o->yrun_t0_y == w->t0_yield && o->yrun_sig == w->sig && o->yrun_sig2 == w->sig2 && o->poll_ret == w->ret
        && o->srun_svc == w->spin_svc && o->srun_t0 == w->spin_t0 && o->spin_ret == w->spin_ret
        && o->lw_sig == w->long_sig && o->lw_end == w->long_end && !memcmp(o->lw_per, w->period, sizeof w->period) && o->lw_paced == w->paced_t0 && o->lw_n == w->periods
        && !memcmp(o->yrun_sites.sig, w->sites.sig, sizeof w->sites.sig) && o->yrun_sites.n == w->sites.n;
}
static void check(const char *what) {
    steps++;
    if (!same() && nf++ < 5) printf("DIFF DM_SPIN=%s step %ld: %s\n", spec ? spec : "(unset)", steps, what);
}
static void svc(void) { old_me.nsvc++; me_.nsvc++; }
static void work(uint64_t ns) { wo.now += ns; wn.now += ns; }
static void yield1(uint64_t x19, uint64_t x28) {
    uint64_t regs[31] = {0}, bo = old_y_bo, early = old_y_early, looks = wo.looks; unsigned n = old_me.lw_n;
    regs[19] = x19; regs[28] = x28; regs[18] = rnd(); regs[29] = rnd();   // x18 and x29 do not count
    svc();
    uint64_t run = wo.now + 7 - old_me.yrun_t0;
    BOTH(old_yield(&old_me, regs), thr_yield(&me_, regs));
    check("yield");
    int paced = old_me.lw_n >= 3 && old_me.lw_paced == old_me.yrun_t0;
    seen[SLEEP] += old_y_bo != bo; seen[EARLY_SLEEP] += old_y_early != early; seen[NOT_IDLE] += wo.looks != looks && old_y_early == early;
    seen[MOVED] += old_me.yrun_t0 == old_me.poll_ret - 7 && !old_me.ypoll_until; seen[PACED] += paced;
    seen[SHORTENED] += paced && old_y_bo != bo && run >= 80000 && wo.last_sleep < run / 8 && wo.last_sleep < 200000;
    seen[HELD] += paced && old_y_bo == bo && run > 3000000; seen[LEARNED] += n < 3 && old_me.lw_n >= 3; seen[FORGOT] += n >= 3 && !old_me.lw_n; seen[COUNTS_WAITING] += old_me.ypoll_until != 0;
}
static void poll1(int64_t ns, int woken) {
    int64_t a, b, r = woken ? 0 : R_TIMEOUT;
    svc();
    if (g_spincfg.sites && ns >= 0 && ns < 20000) {
        uint64_t gap = wo.now + 7 - old_me.poll_ret;
        bool goes_on = old_me.yrun_svc + 1 == old_me.nsvc && gap <= 20000;
        old_worked = goes_on && (old_worked || gap > 3000);
        if (!goes_on) old_two = wo.now + 7;
        else if (old_worked) old_me.yrun_t0 = old_two;
    }
    BOTH(a = old_poll_begin(ns), b = poll_wait_begin(ns, NULL, 0));   // a timeout of 0, new since, never comes here
    if (a != b && nf++ < 5) printf("DIFF DM_SPIN=%s: timeout %lld, was %lld\n", spec ? spec : "(unset)", (long long)b, (long long)a);
    check("timed wait");
    seen[POLL_LONG] += a != ns;
    work(woken ? 300 : (uint64_t)a);
    BOTH(old_poll_end(ns, r), poll_wait_end(ns, r));
    check("timed wait's end");
}
static void spin1(uint64_t site) {
    uint64_t y = old_me.nyield, bo = old_me.nbackoff;
    BOTH(old_spin_wait(1, site), dm_spin_wait(1, site));
    check("spin wait");
    seen[SPIN_SLEEP] += old_me.nbackoff != bo; seen[SPIN_YIELD] += old_me.nyield != y && old_me.nbackoff == bo;
}
static void peer(void) {
    int runs = (int)R(2); uint64_t until = R(3) ? 0 : wo.now + R(400000);
    old_other.runs = other_.runs = runs; old_other.ypoll_until = other_.ypoll_until = until;
}
// Frames of a limiter: work, then yields with registers that repeat until the period has passed; now and then its period changes
static void limiter(void) {
    uint64_t end = wo.now, period = 2500000 + R(14000000), regs = R(4);
    for (int f = 0, n = 6 + (int)R(8); f < n; f++) {
        if (!R(12)) period += R(3000000);
        work(R(1500000)); svc();
        for (int i = 0; wo.now - end < period && i < 40000; i++) { if (!R(300)) peer(); yield1(regs, 0); }
        end = wo.now;
    }
}
static void stretch(void) {
    unsigned kind = (unsigned)R(10), n = 200 + (unsigned)R(600), places = 1 + (unsigned)R(6); uint64_t base = R(5), gap = R(4) ? R(9000) : 19900 + R(200);
    for (unsigned i = 0; i < n; i++) {
        if (!R(40)) peer();
        if (!R(150)) svc();
        work(R(2) ? gap : R(1500));
        switch (kind) {
        case 0: yield1(base + i, i); break;                                // progress
        case 1: case 2: yield1(base + i % places, 0); break;               // a poll over some places
        case 3: spin1(R(100) ? base : R(9)); break;
        case 4: poll1(1 + (int64_t)R(R(5) ? 900 : 21000), !R(200)); break;
        case 5: poll1(30, !R(300)); work(R(500)); yield1(base, 0); break;   // Hyrule Warriors' loop
        case 6: yield1(base, 0); break;
        case 7: svc(); yield1(base, 0); work(998000 + R(1000)); yield1(base, 0); break;   // waits of about 1 ms, the shortest that is learned
        case 8: {   // three places, then one of them for over 1 ms, then another: the run goes on, and that wait is learned from
            static const int at[] = {0, 1, 2, 0};
            svc();
            for (int k = 0; k < 4; k++) yield1(base + (uint64_t)at[k], 0);
            for (int k = 0; k < 1100; k++) yield1(base + 2, 0);
            uint64_t end = old_me.lw_end;
            yield1(base, 0);
            seen[WIDE_LEARN] += old_me.lw_end != end && old_me.yrun_t0 != old_me.yrun_t0_y;
            i += 50; break;
        }
        default: switch (R(4)) { case 0: yield1(R(3), 0); break; case 1: spin1(base); break; case 2: poll1(R(3) ? 500 : -1, !R(20)); break; default: spin1(base); yield1(base, 0); } }
    }
}
static int run(uint64_t start) {
    int needs_sites = spec && strstr(spec, "sites=");
    memset(&wo, 0, sizeof wo); memset(&wn, 0, sizeof wn);
    wo.now = wn.now = start;
    old_other.started = other_.started = 1; old_all = &old_other; g_all = &other_; old_other.all = &old_me; other_.all = &me_; old_me.started = me_.started = 1;
    // The old C read DM_SPIN at the first yield that waits, so sites= did not hold for the yields before it; now it holds from the first yield
    if (needs_sites) { W = &wo; spin_env(); }
    for (int k = 0; k < 60; k++) {
        if (R(3)) stretch(); else limiter();
        if (!R(4)) { uint64_t back = R(2) ? R(3000) : R(30000000); wo.now -= back; wn.now -= back; seen[BACK]++; }   // a clock value that is earlier
        if (!R(5)) work(31000000000ull);
    }
    for (int i = 0; i < 3; i++) { work(31000000000ull); yield1(1, 0); yield1(1, 0); spin1(1); }   // every line of the log
    seen[REPORT] += wo.reports;
    int lines = wo.nlog == wn.nlog;
    for (int i = 0; i < wo.nlog; i++) { int found = 0; for (int j = 0; j < wn.nlog; j++) found |= !strcmp(wo.log[i], wn.log[j]); lines &= found; }
    if (!lines) { nf++; printf("DIFF DM_SPIN=%s: %d log lines, was %d\n", spec ? spec : "(unset)", wn.nlog, wo.nlog); }
    return nf != 0;
}
int main(void) {
    // not a backoff= that overflows once in ns: the old C's result was undefined
    static const char *specs[] = {NULL, NULL, NULL, "", "0", "poll=0", "poll=50", "poll=-3", "poll=x", "poll=99999999999999999999", "backoff=0", "backoff=", "backoff=100", "backoff=400:600", "backoff=70:0", "backoff=5:20",
        "backoff=-5:300", "backoff=250:-1", "backoff= +80 :90", "backoff=x", "backoff=100:5000,backoff=60", "backoff=0000000000000000000000000000100:7", "pace=0", "pace=1",
        "pace=0,backoff=0", "sites=1", "sites=2", "sites=3", "sites=4", "sites=9", "sites=-1", "sites=0", "sites=x", "0,poll=9,,backoff=90:700,pace=0,sites=4", " 0", "00", "pace=0x,nothing",
        "nothing,nothing,nothing,nothing,nothing,nothing,nothing,nothing,nothing,nothing,nothing,nothing,nothing,nothing,nothing,backoff=123:456"};
    enum { N = sizeof specs / sizeof *specs };
    int bad = 0, fds[2]; uint64_t total[N_SEEN] = {0}, got[N_SEEN + 1], all = 0;
    if (pipe(fds)) return 1;
    for (int i = 0; i < N; i++) {   // the switch is read once a process
        fflush(stdout);
        pid_t p = fork();
        if (!p) {
            spec = specs[i]; rs += (uint64_t)i * 0x9E3779B97F4A7C15ull;
            int r = run(i == 1 ? 0 : i == 2 ? ~0ull - 100000000 : 1000000000ull + R(1000000));
            memcpy(got, seen, sizeof seen); got[N_SEEN] = (uint64_t)steps;
            fflush(stdout);
            _exit(write(fds[1], got, sizeof got) != sizeof got || r);
        }
        int st = 1;
        if (p < 0 || waitpid(p, &st, 0) != p || st) { bad = 1; printf("DM_SPIN=%s FAILED\n", specs[i] ? specs[i] : "(unset)"); if (p < 0 || !WIFEXITED(st)) return 1; }
        if (read(fds[0], got, sizeof got) != sizeof got) return 1;
        for (int k = 0; k < N_SEEN; k++) total[k] += got[k];
        all += got[N_SEEN];
    }
    for (int k = 0; k < N_SEEN; k++) if (!total[k]) { bad = 1; printf("never reached: %s\n", names[k]); }
    if (getenv("PN_VERBOSE")) for (int k = 0; k < N_SEEN; k++) printf("%10llu %s\n", (unsigned long long)total[k], names[k]);
    printf("yield waits: %llu steps, %s\n", (unsigned long long)all, bad ? "FAILED" : "as the old C");
    return bad;
}
