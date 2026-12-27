// Horizon rules of single thread SVCs in hle_thread.c, on the Linux PC lane (make GAME=<id> peanuts-kernel), through t_peanuts_lockspin_host.c's setup and stubs:
//   1. SignalToAddress types 1 (increment if equal) and 2 (modify by waiter count if equal): the word and the threads woken, for 0-3 waiters and counts -1 to 3,
//      against mesosphere's KAddressArbiter (SignalAndIncrementIfEqual, SignalAndModifyByWaitingCountIfEqual); a word that is not equal is InvalidState and wakes none;
//   2. a thread created and closed without StartThread goes away (its pthread, its record, its count in the thread limit);
//   3. SetThreadActivity and GetThreadContext3 refuse a thread that has not started or has exited (InvalidState); a thread paused as it calls ExitThread waits for the resume;
//   4. CreateThread and SetThreadCoreMask refuse bad cores and masks (InvalidCoreId, InvalidCombination) and take -1, -2 and -3 as Horizon does;
//   5. a lock word whose owner is no thread (KConditionVariable): ArbitrateLock answers InvalidHandle and does not wait, a signalled condition waiter gets InvalidState; an owner that
//      is a thread, by handle or by ID, exited or not, is waited for.
// The guest threads are real CreateThread / StartThread SVCs whose entries are C functions run by dm_thread_enter below.
#define DM_TEST_OUNCE_STUB 1
#include "t_peanuts_lockspin_host.c"
#include <stdio.h>
static int g_ounce;
int dm_sdk_ounce(void) { return g_ounce; }

void dm_thread_enter(uint64_t entry, uint64_t arg, uint64_t sp) {
    (void)sp; ((void (*)(uint64_t))(uintptr_t)entry)(arg);
    uint64_t r[32] = {0}; svc_thread(0x0A, r); abort();
}
#define P(x) ((uint64_t)(uintptr_t)(x))
static int g_fail;
static void check(int ok, const char *what) { printf("%s %s\n", ok ? "ok  " : "FAIL", what); g_fail += !ok; fflush(stdout); }
static uint64_t svc(int num, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t *out1) {
    uint64_t r[32] = {a0, a1, a2, a3}; svc_thread(num, r); if (out1) *out1 = r[1]; return r[0];
}
static uint32_t create(void (*fn)(uint64_t), uint64_t arg, int core, uint64_t *res) {
    uint64_t r[32] = {0}; r[1] = P(fn); r[2] = arg; r[4] = 44; r[5] = (uint64_t)(int64_t)core; svc_thread(0x08, r);
    if (res) *res = r[0]; return r[0] ? 0 : (uint32_t)r[1];
}
static int wait_for(int (*cond)(uint64_t), uint64_t a) {   // up to 2 s
    for (int i = 0; i < 2000; i++) { if (cond(a)) return 1; usleep(1000); }
    return 0;
}

// ---- 1. SignalToAddress ----
static _Atomic int32_t g_word;
static _Atomic int g_woken;
static void waiter(uint64_t a) { (void)a; if (!svc(0x34, P(&g_word), 2, 10, 5000000000ull, NULL)) atomic_fetch_add(&g_woken, 1); }   // WaitIfEqual(10), 5 s
static int parked(uint64_t n) {
    int k = 0; pthread_mutex_lock(&G);
    for (thr_t *w = g_wait; w; w = w->next) k += w->wkind == 3 && w->waddr == P(&g_word);
    pthread_mutex_unlock(&G); return k == (int)n;
}
static int exited(uint64_t h) { pthread_mutex_lock(&G); thr_t *t = h_peek((uint32_t)h, O_THREAD); int e = t && t->exited; pthread_mutex_unlock(&G); return e; }
static int32_t meso_modify(int32_t v, int nw, int cnt) {   // KAddressArbiter::SignalAndModifyByWaitingCountIfEqual
    if (cnt <= 0) return nw > 0 ? v - 2 : v + 1;
    if (!nw) return v + 1;
    return nw <= cnt ? v - 1 : v;   // (more waiters than count: unchanged)
}
static void signal_cases(int type) {
    int bad = 0;
    for (int nw = 0; nw <= 3; nw++) for (int cnt = -1; cnt <= 3; cnt++) for (int equal = 0; equal <= 1; equal++) {
        atomic_store(&g_word, 10); atomic_store(&g_woken, 0);
        uint32_t hs[3];
        for (int k = 0; k < nw; k++) { hs[k] = create(waiter, 0, 1, NULL); svc(0x09, hs[k], 0, 0, 0, NULL); }
        if (!wait_for(parked, (uint64_t)nw)) { printf("     %d waiters did not park\n", nw); bad++; continue; }
        uint64_t res = svc(0x35, P(&g_word), (uint64_t)type, equal ? 10 : 11, (uint64_t)(int64_t)cnt, NULL);
        int want_woken = !equal ? 0 : cnt <= 0 || cnt > nw ? nw : cnt;
        int32_t want = !equal ? 10 : type == 1 ? 11 : meso_modify(10, nw, cnt);
        // the woken have left the queue; those not woken are still in it
        int ok = wait_for(parked, (uint64_t)(nw - want_woken)) && res == (equal ? 0 : R_BAD_STATE) && atomic_load(&g_word) == want;
        usleep(2000); ok = ok && atomic_load(&g_woken) == want_woken;
        if (!ok) { bad++; printf("     type %d, %d waiters, count %d, %s: result %#llx, word %d (want %d), woken %d (want %d)\n", type, nw, cnt, equal ? "equal" : "not equal",
                                 (unsigned long long)res, atomic_load(&g_word), want, atomic_load(&g_woken), want_woken); }
        svc(0x35, P(&g_word), 0, 0, (uint64_t)-1, NULL);   // the rest
        for (int k = 0; k < nw; k++) { wait_for(exited, hs[k]); svc(0x16, hs[k], 0, 0, 0, NULL); }
    }
    char what[160]; snprintf(what, sizeof what, "SignalToAddress type %d: the word and the threads woken as mesosphere's, 0-3 waiters, counts -1 to 3, equal or not (40 cases)", type);
    check(!bad, what);
}

// ---- 2. a thread closed before StartThread ----
static void nop(uint64_t a) { (void)a; }
// ---- 3. a thread that exits with a pause requested ----
static _Atomic uint32_t g_exit_h;
static void exit_when_asked(uint64_t a) {   // returns into ExitThread once its pause is requested
    (void)a; thr_t *t; pthread_mutex_lock(&G); t = h_peek(atomic_load(&g_exit_h), O_THREAD); pthread_mutex_unlock(&G);
    while (!t || !atomic_load(&t->pause_req)) { usleep(100); if (!t) { pthread_mutex_lock(&G); t = h_peek(atomic_load(&g_exit_h), O_THREAD); pthread_mutex_unlock(&G); } }
}
static int g_base, g_objs;
static int all_gone(uint64_t a) { (void)a; int h, l, o; thr_counts(&h, &l, &o); return thr_limit_used() == g_base && o == g_objs; }   // the pthreads free the records

// ---- 5. lock words ----
static _Atomic uint32_t g_lock, g_key;
static _Atomic uint64_t g_got;
static _Atomic uint32_t g_owner;
static void arbitrate(uint64_t a) { (void)a; atomic_store(&g_got, svc(0x1A, atomic_load(&g_owner), P(&g_lock), 0x1234, 0, NULL)); }
static void cond_wait(uint64_t a) { (void)a; atomic_store(&g_got, svc(0x1C, P(&g_lock), P(&g_key), 0x1234, (uint64_t)-1, NULL)); }
static int waits_as(uint64_t kind) {
    pthread_mutex_lock(&G); int k = 0; for (thr_t *w = g_wait; w; w = w->next) k += w->wkind == (int)kind && w->waddr == P(&g_lock);
    pthread_mutex_unlock(&G); return k == 1;
}
static uint32_t run_waiter(void (*fn)(uint64_t)) { atomic_store(&g_got, ~0ull); uint32_t h = create(fn, 0, 1, NULL); svc(0x09, h, 0, 0, 0, NULL); return h; }
static void lock_owner_cases(void) {
    uint64_t ev[32] = {0}; svc_thread(0x45, ev);
    uint32_t live = create(nop, 0, 1, NULL), gone = create(nop, 0, 1, NULL), done = create(nop, 0, 1, NULL);
    pthread_mutex_lock(&G); uint32_t id = (uint32_t)((thr_t *)h_peek(live, O_THREAD))->id, gone_id = (uint32_t)((thr_t *)h_peek(gone, O_THREAD))->id; pthread_mutex_unlock(&G);
    svc(0x16, gone, 0, 0, 0, NULL); svc(0x09, done, 0, 0, 0, NULL); wait_for(exited, done);
    uint32_t two = create(nop, 0, 1, NULL), other = create(nop, 0, 1, NULL);   // other's ID is two's handle, as after thousands of threads
    pthread_mutex_lock(&G); ((thr_t *)h_peek(other, O_THREAD))->id = two; pthread_mutex_unlock(&G);
    struct { uint32_t owner; int thread; const char *what; } c[] = {
        {0, 0, "0"}, {0x1000 + MAX_H - 1, 0, "an unused handle"}, {gone_id, 0, "the ID of a thread that is gone"}, {(uint32_t)ev[1], 0, "an event's handle"}, {H_CUR_THREAD, 0, "the current thread's pseudo handle"},
        {live, 1, "a thread's handle"}, {id, 1, "a thread's ID"}, {done, 1, "an exited thread's open handle"}, {two, 1, "one thread's handle and another's ID"},
    };
    int arb = 1, sig = 1;
    for (unsigned i = 0; i < sizeof c / sizeof *c; i++) {
        uint32_t word = c[i].owner | WAITERS_BIT;
        atomic_store(&g_owner, c[i].owner); atomic_store(&g_lock, word);
        uint32_t h = run_waiter(arbitrate); int ok;
        if (c[i].thread) { ok = wait_for(waits_as, 1); svc(0x1B, P(&g_lock), 0, 0, 0, NULL); ok = wait_for(exited, h) && ok && !atomic_load(&g_got) && atomic_load(&g_lock) == 0x1234; }
        else { ok = wait_for(exited, h) && atomic_load(&g_got) == R_BAD_HANDLE && atomic_load(&g_lock) == word; if (!ok) svc(0x1B, P(&g_lock), 0, 0, 0, NULL); }
        if (!ok) { arb = 0; printf("     ArbitrateLock, owner %s: result %#llx, word %#x\n", c[i].what, (unsigned long long)atomic_load(&g_got), atomic_load(&g_lock)); }
        svc(0x16, h, 0, 0, 0, NULL);
        // a condition waiter whose lock another one has when it is signalled (the word 0 is a free lock)
        atomic_store(&g_lock, 0x1234); h = run_waiter(cond_wait); ok = wait_for(waits_as, 2);
        atomic_store(&g_lock, c[i].owner ? c[i].owner : WAITERS_BIT); svc(0x1D, P(&g_key), 1, 0, 0, NULL);
        if (c[i].thread) { ok = ok && waits_as(1) && atomic_load(&g_lock) == word; svc(0x1B, P(&g_lock), 0, 0, 0, NULL); ok = wait_for(exited, h) && ok && !atomic_load(&g_got) && atomic_load(&g_lock) == 0x1234; }
        else { ok = wait_for(exited, h) && ok && atomic_load(&g_got) == R_BAD_STATE && atomic_load(&g_lock) == word && !atomic_load(&g_key); if (!ok) svc(0x1B, P(&g_lock), 0, 0, 0, NULL); }
        if (!ok) { sig = 0; printf("     SignalProcessWideKey, owner %s: result %#llx, word %#x\n", c[i].what, (unsigned long long)atomic_load(&g_got), atomic_load(&g_lock)); }
        svc(0x16, h, 0, 0, 0, NULL);
    }
    check(arb, "ArbitrateLock: InvalidHandle at once, the word unchanged, when its owner is no thread; else the lock is waited for");
    check(sig, "SignalProcessWideKey: InvalidState for a waiter whose lock's owner is no thread; else it waits for the lock");
    svc(0x16, two, 0, 0, 0, NULL); svc(0x16, other, 0, 0, 0, NULL); svc(0x16, live, 0, 0, 0, NULL); svc(0x16, done, 0, 0, 0, NULL); svc(0x16, (uint32_t)ev[1], 0, 0, 0, NULL); svc(0x16, (uint32_t)ev[2], 0, 0, 0, NULL);
}
int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    svc_thread_main_init();
    signal_cases(1);
    signal_cases(2);

    int h0, l0;
    g_base = thr_limit_used(); thr_counts(&h0, &l0, &g_objs);
    for (int i = 0; i < 50; i++) svc(0x16, create(nop, 0, 1, NULL), 0, 0, 0, NULL);
    int gone = wait_for(all_gone, 0), h1, l1, o1; thr_counts(&h1, &l1, &o1);
    printf("     thread limit %d (was %d), thread objects %d (were %d), handles %d (were %d)\n", thr_limit_used(), g_base, o1, g_objs, h1, h0);
    check(gone && h1 == h0, "50 threads created and closed without StartThread go away (thread limit, objects, handles back to where they were)");

    // ---- 3. pause and context of a thread that has not started or has exited ----
    hz_ctx_t ctx;
    uint32_t h = create(nop, 0, 1, NULL);
    check(svc(0x32, h, 1, 0, 0, NULL) == R_BAD_STATE && svc(0x33, P(&ctx), h, 0, 0, NULL) == R_BAD_STATE,
          "SetThreadActivity and GetThreadContext3 on a thread not yet started: InvalidState");
    svc(0x09, h, 0, 0, 0, NULL); wait_for(exited, h);
    check(svc(0x32, h, 1, 0, 0, NULL) == R_BAD_STATE && svc(0x33, P(&ctx), h, 0, 0, NULL) == R_BAD_STATE && svc(0x32, h, 0, 0, 0, NULL) == R_BAD_STATE,
          "SetThreadActivity (pause, resume) and GetThreadContext3 on a thread that has exited: InvalidState");
    svc(0x16, h, 0, 0, 0, NULL);
    // paused on its way out: ExitThread waits for the resume, which succeeds, then the thread exits
    h = create(exit_when_asked, 0, 1, NULL); atomic_store(&g_exit_h, h); svc(0x09, h, 0, 0, 0, NULL);
    int ok = svc(0x32, h, 1, 0, 0, NULL) == 0;
    usleep(20000); ok = ok && !exited(h);
    ok = ok && svc(0x32, h, 0, 0, 0, NULL) == 0 && wait_for(exited, h);
    check(ok, "a thread paused as it calls ExitThread waits for the resume, which succeeds, then exits");
    svc(0x16, h, 0, 0, 0, NULL);

    // ---- 4a. Switch 2 (Ounce) 6 cores ----
    g_ounce = 1;
    for (int c = 3; c <= 5; c++) {
        uint64_t r2 = 0, cm2[32];
        uint32_t ho = create(nop, 0, c, &r2);
        memset(cm2, 0, sizeof cm2);
        cm2[2] = ho;
        svc_thread(0x0E, cm2);
        check(!r2 && ho && cm2[1] == (uint64_t)c && cm2[2] == (1ull << c),
              "Ounce CreateThread accepts core 3..5");
        if (ho) svc(0x16, ho, 0, 0, 0, NULL);
    }
    {
        uint64_t r2 = 0, cm2[32] = {0};
        create(nop, 0, 6, &r2);
        check(r2 == R_BAD_CORE, "Ounce CreateThread refuses core 6 with InvalidCoreId");
        uint32_t ho = create(nop, 0, 5, &r2);
        check(!r2 && svc(0x0F, ho, 5, 0x3F, 0, NULL) == 0,
              "Ounce SetThreadCoreMask accepts core 5 with mask 0x3F");
        cm2[2] = ho;
        svc_thread(0x0E, cm2);
        check(cm2[1] == 5 && cm2[2] == 0x3F, "Ounce GetThreadCoreMask reports core 5 and mask 0x3F");
        check(svc(0x0F, ho, 6, 0x3F, 0, NULL) == R_BAD_CORE &&
              svc(0x0F, ho, 0, 0x40, 0, NULL) == R_BAD_CORE,
              "Ounce SetThreadCoreMask refuses core 6 and mask 0x40 with InvalidCoreId");
        svc(0x16, ho, 0, 0, 0, NULL);
    }
    g_ounce = 0;

    // ---- 4. cores and masks ----
    uint64_t res, core, mask;
    create(nop, 0, 64, &res); ok = res == R_BAD_CORE;
    create(nop, 0, 3, &res); ok = ok && res == R_BAD_CORE;    // not one of the process's cores
    create(nop, 0, -1, &res); ok = ok && res == R_BAD_CORE;
    create(nop, 0, -3, &res); ok = ok && res == R_BAD_CORE;
    check(ok, "CreateThread refuses core 64, core 3 (not the process's), -1 and -3 with InvalidCoreId");
    h = create(nop, 0, -2, &res);
    { uint64_t r[32] = {0, 0, h}; svc_thread(0x0E, r); core = r[1]; mask = r[2]; }
    check(!res && core == 0 && mask == 1, "CreateThread core -2: the process's ideal core 0, mask of just that core");
    struct { int c; uint64_t m, want; const char *what; } cm[] = {
        {64, 1, R_BAD_CORE, "core 64"}, {4, 1, R_BAD_CORE, "core 4"}, {-4, 1, R_BAD_CORE, "core -4"}, {0, 0x8, R_BAD_CORE, "a mask outside the process's cores"},
        {0, 0, R_BAD_COMBO, "an empty mask"}, {7, 0, R_BAD_COMBO, "an empty mask with a bad core (the mask is checked first)"}, {1, 1, R_BAD_COMBO, "a mask without its ideal core"},
    };
    ok = 1;
    for (unsigned i = 0; i < sizeof cm / sizeof *cm; i++) {
        uint64_t r = svc(0x0F, h, (uint64_t)(int64_t)cm[i].c, cm[i].m, 0, NULL);
        if (r != cm[i].want) { ok = 0; printf("     SetThreadCoreMask %s: %#llx, want %#llx\n", cm[i].what, (unsigned long long)r, (unsigned long long)cm[i].want); }
    }
    { uint64_t r[32] = {0, 0, h}; svc_thread(0x0E, r); core = r[1]; mask = r[2]; }
    check(ok && core == 0 && mask == 1, "SetThreadCoreMask refuses bad cores and masks (InvalidCoreId, InvalidCombination) and leaves the thread as it was");
    ok = !svc(0x0F, h, 2, 6, 0, NULL); { uint64_t r[32] = {0, 0, h}; svc_thread(0x0E, r); ok = ok && r[1] == 2 && r[2] == 6; }
    ok = ok && !svc(0x0F, h, (uint64_t)-3, 4, 0, NULL); { uint64_t r[32] = {0, 0, h}; svc_thread(0x0E, r); ok = ok && r[1] == 2 && r[2] == 4; }
    ok = ok && !svc(0x0F, h, (uint64_t)-1, 3, 0, NULL); { uint64_t r[32] = {0, 0, h}; svc_thread(0x0E, r); ok = ok && r[1] == 0 && r[2] == 3; }
    ok = ok && !svc(0x0F, h, (uint64_t)-2, 6, 0, NULL); { uint64_t r[32] = {0, 0, h}; svc_thread(0x0E, r); ok = ok && r[1] == 0 && r[2] == 1; }
    check(ok, "SetThreadCoreMask takes core 2 mask 6, -3 (ideal core kept), -1 (don't care) and -2 (the process's ideal core and its mask)");
    svc(0x16, h, 0, 0, 0, NULL);
    lock_owner_cases();

    if (g_fail) { printf("FAILED: %d\n", g_fail); return 1; }
    printf("all passed\n"); return 0;
}
