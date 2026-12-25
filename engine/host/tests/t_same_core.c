// Two game threads pinned to one core: on Horizon they never run at the same moment. The host gives each a pthread, and a thread of lower priority that is woken runs beside
// its waker (hle_thread.c, dm_yield_to_core_peers), unless the core lock is on (core_preempt lock). Super Mario Odyssey's file loader (priority 45) wakes a thread of priority 47
// on core 0 and allocates from a heap without a lock, as the other one does. The threads, SVCs and stand-ins are those of t_peanuts_syncstress.c.
// Run: ./t_same_core off | lock
#define main syncstress_main
#include "t_peanuts_syncstress.c"
#undef main

static struct { uint32_t wh, rh; _Atomic uint64_t low; uint64_t seen; int64_t limit; _Atomic int done; } g_sc;
static void on_cpu(int n) { cpu_set_t c; CPU_ZERO(&c); CPU_SET(n, &c); sched_setaffinity(0, sizeof c, &c); }   // each on its own CPU: Linux may leave a woken thread on its waker's
// guest code without an SVC, counting, until the other is through
GUEST static void sc_low(uint64_t a) {
    (void)a; on_cpu(1);
    uint32_t h[1] = {g_sc.rh}; if (SVC(0x18, 0, h, 1, -1)) fail("the wait of the lower priority");
    do atomic_fetch_add(&g_sc.low, 1); while (!atomic_load(&g_sc.done));
}
// wakes the other, then guest code without an SVC: how often the other's count moved meanwhile. A thread that takes turns with it sees one step a turn
GUEST static void sc_high(uint64_t a) {
    (void)a; on_cpu(0);
    if (SVC(0x11, g_sc.wh, 0, 0, 0)) fail("SignalEvent");
    uint64_t was = atomic_load(&g_sc.low);
    for (uint64_t end = now_ns() + (uint64_t)g_sc.limit; g_sc.seen <= 1000 && now_ns() < end;)
        for (int i = 0; i < 1000; i++) { uint64_t v = atomic_load(&g_sc.low); g_sc.seen += v != was; was = v; }
    atomic_store(&g_sc.done, 1);
}

int main(int argc, char **argv) {
    int lock = argc == 2 && !strcmp(argv[1], "lock");
    if (!lock && !(argc == 2 && !strcmp(argv[1], "off"))) { puts("usage: t_same_core off | lock"); return 2; }
    signal(SIGALRM, on_alarm); alarm(20);
    setenv("DM_CORE_PREEMPT", lock ? "lock" : "0", 1); setenv("DM_CORE_LOCK_SECS", "0", 1);
    g_sc.limit = lock ? 100000000 : 5000000000;   // without the lock it ends as soon as both were seen running
    svc_thread_main_init();
    new_event(&g_sc.wh, &g_sc.rh);
    uint32_t low = spawn(sc_low, NULL, 47, 0, 0);
    for (;;) { pthread_mutex_lock(&G); thr_t *t = h_peek(low, O_THREAD); int parked = t && t->wkind == 4; pthread_mutex_unlock(&G); if (parked) break; main_idle(100); }
    uint32_t high = spawn(sc_high, NULL, 45, 0, 0);
    join(high); join(low);
    printf("     the waker saw the woken thread's count move %llu times, of %llu steps in all\n", (unsigned long long)g_sc.seen, (unsigned long long)atomic_load(&g_sc.low));
    if (lock) check(g_sc.seen < 50, "core lock: the woken thread of lower priority takes turns with its waker");
    else check(g_sc.seen > 1000, "no core lock: the woken thread of lower priority runs at the same moment as its waker (Horizon never does this)");
    return g_fail != 0;
}
