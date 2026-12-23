// SPDX-License-Identifier: GPL-3.0-only
// The yield back-off, yield pacing, spin waits and short timed waits as they were in C (engine/host/hle_thread.c), kept as the reference of compare.c, which gives
// what they call and the thread's record. The host uses crates/rt-scheduler/src/yield_wait.rs, which holds the rules and the reasons for them.
static struct { int init, gate_off, pace_off; long long poll_us; char backoff[32]; uint32_t sites; } g_spincfg = { .poll_us = -1 };
static void spin_env(void) {
    if (g_spincfg.init) return;
    const char *e = pn_env_get("DM_SPIN"); if (!e) { g_spincfg.init = 1; return; }
    char spec[128]; strlcpy(spec, e, sizeof spec); char *sv = NULL;
    for (char *t = strtok_r(spec, ",", &sv); t; t = strtok_r(NULL, ",", &sv)) {
        if (!strcmp(t, "0")) g_spincfg.gate_off = 1;
        else if (!strncmp(t, "poll=", 5)) g_spincfg.poll_us = strtoll(t + 5, 0, 10);
        else if (!strncmp(t, "backoff=", 8)) strlcpy(g_spincfg.backoff, t + 8, sizeof g_spincfg.backoff);
        else if (!strcmp(t, "pace=0")) g_spincfg.pace_off = 1;
        else if (!strncmp(t, "sites=", 6)) g_spincfg.sites = (uint32_t)strtoul(t + 6, 0, 10);
    }
    g_spincfg.init = 1;
}
#define SPIN_GAP_NS 20000
static int64_t g_yb_cap = -1, g_yb_start = 2000000;
static void yield_backoff_init(void) {
    if (g_yb_cap >= 0) return;
    spin_env(); const char *e = g_spincfg.backoff; int64_t cap = 250000;
    if (e && *e) { cap = atoll(e) * 1000; const char *c = strchr(e, ':'); if (c) g_yb_start = atoll(c + 1) * 1000; }
    if (!cap) LOG("DM_SPIN backoff=0: no back-off on repeated yields (plain sched_yield spin)"); else if (e && *e) LOG("DM_SPIN backoff: back off after %lld µs of repeated yields, sleeping at most %lld µs at a time", (long long)(g_yb_start / 1000), (long long)(cap / 1000));
    g_yb_cap = cap;
}
static uint64_t yield_sleep_ns(uint64_t run_ns) {
    uint64_t s = run_ns / 8; if (s < 10000) s = 10000;
    return s < (uint64_t)g_yb_cap ? s : (uint64_t)g_yb_cap;
}
static uint64_t yield_backoff_ns(uint64_t run_ns) {
    yield_backoff_init();
    if (!g_yb_cap || run_ns < (uint64_t)g_yb_start) return 0;
    return yield_sleep_ns(run_ns);
}
static _Atomic uint64_t g_y_n, g_y_bo, g_y_early, g_y_paced, g_y_per, g_y_rep;
static void yield_sleep(thr_t *me, uint64_t bo) {
    if (bo) { me->nbackoff++; atomic_fetch_add_explicit(&g_y_bo, 1, memory_order_relaxed); me->sleeping = 1; handoff_notify_unlocked(me); struct timespec ts = {0, (long)bo}; nanosleep(&ts, 0); me->sleeping = 0; }
    else sched_yield();
}
static void yield_for(thr_t *me, uint64_t run_ns) { yield_sleep(me, yield_backoff_ns(run_ns)); }
#define YIELD_IDLE_NS 50000
#define YIELD_LEARN_NS 1000000
#define YIELD_PACE_GUARD_NS 150000
static int yield_pace_on(void) {
    static int on = -1;
    if (on < 0) { spin_env(); on = !g_spincfg.pace_off; if (!on) LOG("DM_SPIN pace=0: yields back off only after 2 ms and never pace to a learned deadline"); }
    return on;
}
static int yield_others_idle(thr_t *me, uint64_t now) {
    if (me->ychk_ns && now - me->ychk_ns < 100000) return me->ychk_idle;
    int idle = 1;
    pthread_mutex_lock(&G);
    for (thr_t *t = g_all; t && idle; t = t->all)
        if (t != me && t->started && !t->exited && !t->host_owned && thr_runnable(t) && atomic_load_explicit(&t->ypoll_until, memory_order_relaxed) <= now) idle = 0;
    pthread_mutex_unlock(&G);
    me->ychk_ns = now; me->ychk_idle = idle;
    return idle;
}
static void yield_learn(thr_t *me, uint64_t sig, uint64_t end) {
    uint64_t p = end - me->lw_end;
    if (sig == me->lw_sig && me->lw_end && end > me->lw_end && p >= 2000000 && p <= 100000000) me->lw_per[me->lw_n++ & 3] = p;
    else me->lw_n = 0;
    me->lw_sig = sig; me->lw_end = end;
}
static void yield_wait(thr_t *me, uint64_t sig, uint64_t now) {
    uint64_t run = now - me->yrun_t0, bo = yield_backoff_ns(run);
    if (g_yb_cap && yield_pace_on()) {
        if (!bo && run >= YIELD_IDLE_NS && yield_others_idle(me, now)) { bo = yield_sleep_ns(run); atomic_fetch_add_explicit(&g_y_early, 1, memory_order_relaxed); }
        if (bo && me->lw_n >= 3 && sig == me->lw_sig) {
            uint64_t per = me->lw_per[0]; for (unsigned i = 1; i < (me->lw_n < 4 ? me->lw_n : 4); i++) if (me->lw_per[i] < per) per = me->lw_per[i];
            uint64_t dl = me->lw_end + per;
            if (now + YIELD_PACE_GUARD_NS < dl) { if (now + bo + YIELD_PACE_GUARD_NS > dl) bo = dl - YIELD_PACE_GUARD_NS - now; }
            else if (now < dl + YIELD_PACE_GUARD_NS) bo = 0;
            if (me->lw_paced != me->yrun_t0) { me->lw_paced = me->yrun_t0; atomic_fetch_add_explicit(&g_y_paced, 1, memory_order_relaxed); atomic_store_explicit(&g_y_per, per, memory_order_relaxed); }
        }
    }
    yield_sleep(me, bo);
}
static void yield_report(uint64_t now) {
    uint64_t last = atomic_load_explicit(&g_y_rep, memory_order_relaxed);
    if (!last) { atomic_compare_exchange_strong(&g_y_rep, &last, now); return; }
    if (now - last < 30000000000ull || !atomic_compare_exchange_strong(&g_y_rep, &last, now)) return;
    static uint64_t pn, pbo, pe, pp, pcpu; struct timespec ts; uint64_t cpu = 0;
    if (!clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts)) cpu = (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
    uint64_t n = atomic_load(&g_y_n), bo = atomic_load(&g_y_bo), e = atomic_load(&g_y_early), p = atomic_load(&g_y_paced), per = atomic_load(&g_y_per);
    double s = (now - last) / 1e9;
    LOG("yields last %.0f s: %llu, back-off sleeps %llu (%llu before 2 ms: no other guest thread busy), waits paced to a learned period %llu (last %.2f ms)%s; process CPU %.0f%% (100 = one core)",
        s, (unsigned long long)(n - pn), (unsigned long long)(bo - pbo), (unsigned long long)(e - pe), (unsigned long long)(p - pp), per / 1e6, yield_pace_on() ? "" : " [DM_SPIN pace=0]",
        pcpu && cpu > pcpu ? (cpu - pcpu) / 1e7 / s : 0);
    pn = n; pbo = bo; pe = e; pp = p; pcpu = cpu;
}
static void thr_yield(thr_t *me, const uint64_t *regs) {
    if (!me) { sched_yield(); return; }
    uint64_t y0 = now_ns(), sig = 0xcbf29ce484222325ull;
    for (int i = 19; i <= 28; i++) sig = (sig ^ regs[i]) * 0x100000001b3ull;
    int moved = me->yrun_svc + 1 == me->nsvc && me->yrun_sig != sig && me->yrun_sig2 != sig;
    if (g_spincfg.sites) PN_SCHED(moved = pn_sched_yield_moved(&me->yrun_sites, me->yrun_svc + 1 == me->nsvc, sig, g_spincfg.sites), (void)0);
    me->nyield++; atomic_fetch_add_explicit(&g_y_n, 1, memory_order_relaxed);
    if (me->yrun_svc + 1 != me->nsvc || moved) {
        if (me->yrun_t0 == me->yrun_t0_y && me->poll_ret >= me->yrun_t0 + YIELD_LEARN_NS) yield_learn(me, me->yrun_sig, me->poll_ret);
        me->yrun_t0 = me->yrun_t0_y = y0;
    }
    me->yrun_svc = me->nsvc; me->yrun_sig2 = me->yrun_sig; me->yrun_sig = sig;
    if (!moved) yield_wait(me, sig, y0);
    me->poll_ret = now_ns();
    atomic_store_explicit(&me->ypoll_until, !moved && me->poll_ret - me->yrun_t0 >= YIELD_IDLE_NS ? me->poll_ret + SPIN_GAP_NS : 0, memory_order_relaxed);
    yield_report(me->poll_ret);
}
void dm_spin_wait(uint64_t gate, uint64_t site) {
    static int on = -1; static uint64_t poll_ns;
    if (on < 0) { spin_env(); poll_ns = (uint64_t)(g_spincfg.poll_us >= 0 ? g_spincfg.poll_us : 2000) * 1000; on = !g_spincfg.gate_off;
                  if (!on) LOG("DM_SPIN=0: spin waits do not yield or sleep"); else if (g_spincfg.poll_us >= 0) LOG("DM_SPIN poll: spin waits poll for %llu µs, then yield", (unsigned long long)(poll_ns / 1000)); }
    thr_t *me = pthread_getspecific(g_keythr);
    if (!me) return;
    uint64_t now = now_ns();
    if (me->srun_svc != me->nsvc || now - me->spin_ret > SPIN_GAP_NS) me->srun_t0 = now;
    me->srun_svc = me->nsvc; me->nspin++;
    if (site != me->spin_site || !me->spin_mod) { const module_t *m = module_of((void *)gate); me->spin_mod = m ? m->name : "?"; me->spin_site = site; }
    if (on && now - me->srun_t0 >= poll_ns) { me->nyield++; yield_for(me, now - me->srun_t0); }
    me->spin_ret = now_ns();
    atomic_store_explicit(&me->ypoll_until, me->spin_ret - me->srun_t0 >= YIELD_IDLE_NS ? me->spin_ret + SPIN_GAP_NS : 0, memory_order_relaxed);
}
static int64_t poll_wait_begin(int64_t ns) {
    if (ns <= 0 || ns >= 20000 || dm_detclock_enabled()) return ns;
    thr_t *me = pthread_getspecific(g_keythr); if (!me) return ns;
    uint64_t now = now_ns();
    if (me->yrun_svc + 1 != me->nsvc || now - me->poll_ret > SPIN_GAP_NS) me->yrun_t0 = now;
    me->yrun_svc = me->nsvc;
    uint64_t bo = yield_backoff_ns(now - me->yrun_t0);
    if (bo <= (uint64_t)ns) return ns;
    me->nyield++; me->nbackoff++;
    return (int64_t)bo;
}
static void poll_wait_end(int64_t ns, int64_t r) {
    if (ns <= 0 || ns >= 20000 || dm_detclock_enabled()) return;
    thr_t *me = pthread_getspecific(g_keythr); if (!me) return;
    if (r == R_TIMEOUT) me->poll_ret = now_ns(); else me->yrun_svc = 0;
}
