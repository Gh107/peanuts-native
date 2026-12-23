// yield pacing (hle_thread.c thr_yield, crates/rt-scheduler yield_wait.rs) on the Linux PC lane: make GAME=<id> peanuts-yieldpace. hle_thread.c is compiled as for t_peanuts_lockspin
// (as if for Android on arm64, the signal context read as x86's), with the clock, nanosleep and sched_yield replaced: the clock moves only by the sleeps the host
// asks for and by the time the test says, so the back-off's decisions are exact. One guest thread (the main thread) yields with the same callee-saved registers
// as a poll keeps them; a second thread record stands for another guest thread that is busy, or that waits at a yield itself.
#define _GNU_SOURCE
#include "../dm.h"
#include <assert.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>
static __uint128_t g_no_v[32];
#undef PLAT_UC_X
#undef PLAT_UC_FP
#undef PLAT_UC_LR
#undef PLAT_UC_SP
#undef PLAT_UC_PC
#undef PLAT_UC_CPSR
#undef PLAT_UC_V
#undef PLAT_UC_FPSR
#undef PLAT_UC_FPCR
#define PLAT_UC_X(uc, i) ((uint64_t)((uc) != NULL) * 0 + (uint64_t)(i) * 0)
#define PLAT_UC_FP(uc) 0
#define PLAT_UC_LR(uc) 0
#define PLAT_UC_SP(uc) ((uint64_t)(uc)->uc_mcontext.gregs[REG_RSP])
#define PLAT_UC_PC(uc) ((uint64_t)(uc)->uc_mcontext.gregs[REG_RIP])
#define PLAT_UC_CPSR(uc) 0
#define PLAT_UC_V(uc) g_no_v
#define PLAT_UC_FPSR(uc) 0
#define PLAT_UC_FPCR(uc) 0
#undef dm_slot_get
#define dm_slot_get(s) ((void *)0)

static uint64_t clk = 1000000000ull;   // the test's clock (ns)
static uint64_t n_sleeps, last_sleep;
static uint64_t test_now_ns(void) { return clk; }
static int test_nanosleep(const struct timespec *req, struct timespec *rem) { (void)rem; last_sleep = (uint64_t)req->tv_sec * 1000000000ull + (uint64_t)req->tv_nsec; clk += last_sleep; n_sleeps++; return 0; }
static int test_sched_yield(void) { clk += 1000; return 0; }   // a plain yield takes 1 µs
#define now_ns test_now_ns
#define nanosleep test_nanosleep
#define sched_yield test_sched_yield
#include "../hle_thread.c"
#undef now_ns
#undef nanosleep
#undef sched_yield

// ---- the host services hle_thread.c takes from other files ----
struct dm_flags g_flag;
uint64_t g_t0_ns;
void crash_thread_init(void) {}
void guest_thread_init(void) {}
void guest_thread_set_id(uint64_t id) { (void)id; }
void guest_gate_stack(int own_stack) { (void)own_stack; }
void gate_obs_set(int id, void (*fn)(uint64_t *regs, int param)) { (void)id; (void)fn; }   // hle.c's observation gates (hle_thread.c guest_lock_attach registers one)
void *guest_sym(const char *name) { (void)name; return NULL; }
uint64_t guest_ns(void) { return clk; }
int dm_detclock_enabled(void) { return 0; }
void dm_thread_enter(uint64_t entry, uint64_t arg, uint64_t sp) { (void)entry; (void)arg; (void)sp; abort(); }
__thread _Atomic int dm_host_work;
pthread_key_t g_key18;
int plat_mem_read(uint64_t addr, void *out, size_t len) { (void)addr; (void)out; (void)len; return -1; }
plat_thread_t plat_thread_of(pthread_t t) { (void)t; return 0; }
plat_thread_t plat_thread_self(void) { return 0; }
void plat_thread_set_name(const char *name) { (void)name; }
int plat_thread_suspend(plat_thread_t t) { (void)t; return -1; }
int plat_thread_get_regs(plat_thread_t t, plat_regs_t *r) { (void)t; (void)r; return -1; }
void plat_thread_resume(plat_thread_t t) { (void)t; }
int plat_thread_run_state(plat_thread_t t) { (void)t; return -1; }
int64_t plat_thread_cpu_us(plat_thread_t t) { (void)t; return 0; }
int plat_threads(plat_thread_t **list, unsigned *n) { (void)list; (void)n; return -1; }
void plat_threads_release(plat_thread_t *list, unsigned n) { (void)list; (void)n; }
int plat_qos_set_self(plat_qos_t q) { (void)q; return 0; }
plat_qos_t plat_qos_of(pthread_t t) { (void)t; return PLAT_QOS_USER_INITIATED; }
void *plat_qos_override_start(pthread_t t, plat_qos_t q) { (void)t; (void)q; return NULL; }
void plat_qos_override_end(void *o) { (void)o; }
size_t plat_page_size(void) { return 4096; }
module_t *module_of(const void *p) { (void)p; return NULL; }

// ---- the test ----
static uint64_t regs[32];
static void yield1(void) { for (int i = 0; i < 32; i++) regs[i] = 0; for (int i = 19; i <= 28; i++) regs[i] = 0x1000 + i; svc_thread(0x0B, regs); }
static void other_svc(void) { uint64_t r[32] = {0}; r[1] = 0xFFFF8000; svc_thread(0x0C, r); }   // GetThreadPriority of the current thread: any other SVC ends a run
// One wait: yields until the clock reaches dl; returns the clock (when the poll sees the deadline passed and leaves)
static uint64_t wait_until(uint64_t dl) { other_svc(); while (clk < dl) yield1(); return clk; }
// The run length at which the first back-off sleep came, for a wait of 3 ms
static uint64_t first_sleep_at(void) {
    clk += 100000; other_svc();
    uint64_t t0 = clk, s0 = n_sleeps;
    while (n_sleeps == s0 && clk - t0 < 3000000) yield1();
    return n_sleeps == s0 ? 0 : clk - last_sleep - t0;
}
int main(void) {
    alarm(20);
    svc_thread_main_init();
    thr_t *other = calloc(1, sizeof *other);
    other->started = other->entered = 1; other->handle = 0x2000;
    pthread_mutex_lock(&G); other->all = g_all; g_all = other; pthread_mutex_unlock(&G);

    // Another guest thread works: the back-off keeps its 2 ms start (handoffs between working threads, Tears of the Kingdom's main thread)
    uint64_t at = first_sleep_at();
    printf("busy peer: first back-off sleep after %.0f µs of yields\n", at / 1e3);
    assert(at >= 2000000);
    puts("PASS: with another guest thread at work, yields back off after 2 ms, not before");

    // The other thread sleeps: nothing else in the game works, so the wait backs off after 50 µs (YIELD_IDLE_NS in yield_wait.rs)
    other->sleeping = 1;
    at = first_sleep_at();
    printf("idle: first back-off sleep after %.0f µs of yields\n", at / 1e3);
    assert(at >= 50000 && at < 50000 + 120000);
    other->sleeping = 0;
    puts("PASS: with no other guest thread at work, yields back off after 50 µs");

    // The other thread waits at a yield itself (it polls too): it is not busy
    atomic_store(&other->ypoll_until, ~0ull);
    at = first_sleep_at();
    assert(at >= 50000 && at < 50000 + 220000);
    atomic_store(&other->ypoll_until, 0);
    puts("PASS: a thread that waits at a yield does not count as busy");

    // Yields that move on (different callee-saved registers each time) never sleep, idle or not
    other->sleeping = 1;
    clk += 100000; other_svc();
    uint64_t s0 = n_sleeps;
    for (int i = 0; i < 5000; i++) { for (int j = 19; j <= 28; j++) regs[j] = (uint64_t)i * 7 + j; svc_thread(0x0B, regs); }
    assert(n_sleeps == s0);
    puts("PASS: yields between steps of work return at once");

    // A frame limiter: wait until 16.68 ms after the last wait ended (Three Houses' main+0x5be430), 2 ms of work per frame, the other thread asleep
    const uint64_t T = 16680000;
    uint64_t end = clk, late_first = 0, late_max_after = 0, s_first = 0, s_after = 0;
    for (int f = 0; f < 40; f++) {
        clk += 2000000;
        uint64_t dl = end + T, sl = n_sleeps, e = wait_until(dl), late = e - dl;
        if (f < 4) { if (late > late_first) late_first = late; s_first += n_sleeps - sl; }
        if (f >= 8) { if (late > late_max_after) late_max_after = late; s_after += n_sleeps - sl; }
        end = e;
    }
    printf("limiter: late up to %.0f µs in the first 4 frames (%.0f sleeps a frame), up to %.0f µs from frame 8 (%.1f sleeps a frame)\n", late_first / 1e3, s_first / 4.0, late_max_after / 1e3, s_after / 32.0);
    assert(late_first > 50000);
    assert(late_max_after <= 5000);
    assert(atomic_load(&g_y_paced) > 0);
    puts("PASS: a periodic wait ends on time once its period is learned");

    // The same limiter while another guest thread works: no pacing before the 2 ms start, and pacing never makes a sleep longer
    other->sleeping = 0;
    for (int f = 0; f < 10; f++) { clk += 2000000; uint64_t dl = end + T, e = wait_until(dl); assert(e - dl <= 5000); end = e; }
    puts("PASS: pacing holds with a busy peer too (sleeps only after 2 ms)");
    return 0;
}
