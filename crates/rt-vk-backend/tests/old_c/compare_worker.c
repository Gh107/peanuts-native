// SPDX-License-Identifier: GPL-3.0-only
// The replay worker before (archive/c-reference vka_worker.c as WORKER) and after (src/diag/host/replay_worker.rs): tests/test_worker_old_c.py builds this file with each, runs
// both and compares what every thread of every configuration wrote. The game is made up: queues, command lists with signals and waits, CPU stores, presents, CPU waits, from a
// fixed seed. The real scheduler, job and record-copy code runs; the rest of the replay (vka_exec.c, vka_dev.c, vka_present.c) is a stand-in that writes what it is asked.
//
// Nothing depends on how fast a thread runs: the worker's clock stands still but for what its replay spends, and its one timed wait (a millisecond, while a queue is parked) ends
// when this file says so. The game's side changes what the worker reads only while the worker is at that wait or has nothing to do.
// Linked with --wrap for the functions named __wrap_* here. Usage: <program> <the configurations>, in an empty folder.
#include "dm.h"
#undef LOG
#define LOG(fmt, ...) h_say("[dm] " fmt "\n", ##__VA_ARGS__)
void h_say(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
#ifdef WORKER
#include WORKER
#else
#include "vka.h"
#include "vka_hal.h"
#include "vka_qsched.h"
#include "../nvn/nvn_gpu.h"
#include "../../include/pn_engine_config.h"
#endif
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <stdarg.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

int vka_wait_pass(uint32_t op, const void *a, const uint8_t *rec);
void vka_event_replayed(volatile uint32_t *w, uint32_t mode, uint32_t v);
void vka_worker_waits(uint64_t *room_ns, uint64_t *sub_ns);
uint64_t vka_worker_sub_cpu(void);
void vka_qtrace(int kind, uint64_t q, uint64_t fence, uint64_t x, uint32_t a, uint32_t b, uint32_t c, uint32_t d, const volatile void *w);
void vka_qtrace_dump(void);

typedef unsigned long long ull;
static uint64_t h_seed;
static uint64_t h_rnd(void) { h_seed ^= h_seed << 13; h_seed ^= h_seed >> 7; h_seed ^= h_seed << 17; return h_seed >> 7; }
#define R(n) (h_rnd() % (uint64_t)(n))

// ---------- The threads: a file, a clock and a place to wait ----------
enum { GAME, REPLAY };
static _Thread_local int h_me;   // GAME or REPLAY
static FILE *h_out[2];
static _Atomic uint64_t h_now[2];
static _Atomic uint64_t h_came, h_let;   // how often the worker came to its timed wait, and was let go on
static _Atomic int h_free;               // it need not wait there: the game's thread waits for it
static _Atomic int h_reads;              // its looks at the clock since it gave the last job back
static _Atomic uint64_t h_given, h_back; // the jobs it was given and that it gives back
static int h_cfg, h_no_thread;
static _Thread_local int h_no_memory;

void h_say(const char *fmt, ...) {
    char b[1024], *nil;
    va_list v;
    va_start(v, fmt);
    vsnprintf(b, sizeof b, fmt, v);
    va_end(v);
    while ((nil = strstr(b, "(nil)"))) { memcpy(nil, "0x0", 3); memmove(nil + 3, nil + 5, strlen(nil + 5) + 1); }   // (glibc's %p of NULL; bionic's is 0x0)
    fputs(b, h_out[h_me]);
}
static void h_pause(void) { usleep(20); }
static void h_wait_there(void) {
    uint64_t n = atomic_fetch_add(&h_came, 1) + 1;
    while (atomic_load(&h_let) < n) if (atomic_load(&h_free)) atomic_store(&h_let, n); else h_pause();
}
static int h_waits_there(void) { return atomic_load(&h_came) > atomic_load(&h_let); }
static void h_spend(uint64_t ns) { atomic_fetch_add(&h_now[h_me], ns); }

int __real_clock_gettime(clockid_t id, struct timespec *t);
int __wrap_clock_gettime(clockid_t id, struct timespec *t) {
    if (id != CLOCK_MONOTONIC && id != CLOCK_THREAD_CPUTIME_ID) return __real_clock_gettime(id, t);
    uint64_t ns = atomic_load(&h_now[h_me]);
    if (id == CLOCK_THREAD_CPUTIME_ID) ns /= 2;
    else if (h_me == REPLAY) atomic_fetch_add(&h_reads, 1);
    *t = (struct timespec){.tv_sec = (time_t)(ns / 1000000000), .tv_nsec = (long)(ns % 1000000000)};
    return 0;
}
int __real_pthread_cond_timedwait(pthread_cond_t *c, pthread_mutex_t *m, const struct timespec *until);
int __wrap_pthread_cond_timedwait(pthread_cond_t *c, pthread_mutex_t *m, const struct timespec *until) {   // the C's wait
    if (h_me != REPLAY) return __real_pthread_cond_timedwait(c, m, until);
    pthread_mutex_unlock(m);
    h_wait_there();
    pthread_mutex_lock(m);
    return ETIMEDOUT;
}
long __real_syscall(long n, long a, long b, long c, long d, long e, long f);
long __wrap_syscall(long n, long a, long b, long c, long d, long e, long f) {   // std's Condvar::wait_timeout: the one futex call with a time
    if (h_me != REPLAY || n != SYS_futex || (b & 0x7f) != 9 || !d) return __real_syscall(n, a, b, c, d, e, f);
    h_wait_there();
    errno = ETIMEDOUT;
    return -1;
}
ssize_t __real_write(int fd, const void *p, size_t n);
ssize_t __wrap_write(int fd, const void *p, size_t n) { return fd == 2 && h_out[h_me] ? (ssize_t)fwrite(p, 1, n, h_out[h_me]) : __real_write(fd, p, n); }   // the log of rt-config
void *__real_malloc(size_t n);
void *__wrap_malloc(size_t n) { return h_no_memory && n > 500000 ? NULL : __real_malloc(n); }
typedef struct { void *(*run)(void *); void *arg; } h_thread;
static void *h_start(void *p) {
    h_thread t = *(h_thread *)p;
    free(p);
    h_me = REPLAY;
    return t.run(t.arg);
}
int __real_pthread_create(pthread_t *t, const pthread_attr_t *a, void *(*run)(void *), void *arg);
int __wrap_pthread_create(pthread_t *t, const pthread_attr_t *a, void *(*run)(void *), void *arg) {
    if (h_no_thread) return EAGAIN;
    h_thread *h = __real_malloc(sizeof *h);
    *h = (h_thread){run, arg};
    return __real_pthread_create(t, a, h_start, h);
}
int __wrap_sched_setaffinity(pid_t tid, size_t n, const cpu_set_t *set) {
    uint32_t cores = 0;
    for (int c = 0; c < 32; c++) if (CPU_ISSET(c, set)) cores |= 1u << c;
    h_say("pin %s to %#x, %d\n", tid ? "a thread" : "this thread", cores, n == sizeof *set);
    errno = EINVAL;
    return !tid && h_cfg % 4 == 0 ? -1 : 0;
}

// ---------- The game's memory ----------
enum { WORDS = 12, SYNCS = 6, LIST = 512, ALL = 32 << 20 };
#define AT ((uint8_t *)0xA00000000)
static uint8_t *h_list;   // the next command list
static volatile uint32_t *h_word(uint64_t i) { return (volatile uint32_t *)(AT + 64 * i); }
static PnNvnSync *h_sync(uint64_t i) { return (PnNvnSync *)(AT + 4096 + 64 * i); }
static uint32_t h_plan[WORDS];   // the value each word has once all that was asked for is done
uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { return a < (uintptr_t)AT || a + n > (uintptr_t)AT + ALL; }

// ---------- The host: vka_dev.c ----------
vka_dev V;
PnRgTfQueue vka_tf_q;
static struct PnEngineConfig h_config;
static struct PnLiveControls h_live;
static uint64_t h_fence, h_frame = 1, h_gates, h_opened[3], h_armed;
static _Atomic uint64_t h_queued, h_done;
static int h_stuck;
static struct { uint64_t fence; uint32_t word, mode, value; } h_effect[65536];   // the signals replayed, which the GPU writes when it gets there
static uint32_t h_effects, h_landed;
const struct PnEngineConfig *vka_rt_cfg(void) { return h_cfg % 11 == 3 ? NULL : &h_config; }
struct PnLiveControls *vka_rt_live(void) { return h_cfg % 11 == 3 ? NULL : &h_live; }
int vka_rt_red_repeat(void) { return 1; }
uint64_t vka_fence_next(void) { return ++h_fence; }
uint64_t vka_fence_last(void) { return h_fence; }
uint64_t vka_fence_queued(void) { return h_queued; }
uint64_t vka_done(void) { return h_done; }
uint64_t vka_frame(void) { return h_frame; }
void vka_gpu_stuck(int r, const char *what) { h_say("stuck: %d, %s\n", r, what); h_stuck = 1; }
uint64_t vka_fp_host(const char *who) {
    char name[17] = "";
    if (who) prctl(PR_GET_NAME, name);
    h_say("host's floating point for %s, %s\n", who ? who : "a call", name);
    return 0;
}
static int h_hold;   // the worker stays at its job until the game's thread has to wait for it
static _Atomic int h_met;
uint64_t vka_wd_enter(int call) {
    if (!h_hold) { h_say("waits for the worker where it need not\n"); abort(); }
    h_say("watched: %d\n", call);
    atomic_store(&h_met, 1);
    atomic_store(&h_free, 1);
    return 77;
}
void vka_wd_leave(uint64_t was) {
    if (!was) return;
    h_say("no longer watched: %llu\n", (ull)was);
    atomic_store(&h_free, 0);
    h_spend(7000000);
}
static void h_held(void) { while (h_hold && !atomic_load(&h_met)) h_pause(); }
int vka_gate_banned(const volatile uint32_t *w) { return w == h_word(0) && h_cfg % 3 == 0; }
uint64_t vka_gate_add(volatile uint32_t *w, uint32_t mode, uint32_t value, uint64_t fence, uint64_t park_ns, VkEvent *ev) {
    uint64_t g = (h_gates + (uint64_t)h_cfg) % 5 ? h_gates + 100 : 0;
    h_gates++;
    h_say("gate at %p: %u %u, submission %llu, %llu ns: %llu\n", (const void *)w, mode, value, (ull)fence, (ull)park_ns, (ull)g);
    *ev = g % 2 ? (VkEvent)(uintptr_t)(g * 8) : VK_NULL_HANDLE;
    return g;
}
void vka_gate_stats(uint64_t *word, uint64_t *cpu, uint64_t *time, uint64_t *ns) { *word = h_opened[0]; *cpu = h_opened[1]; *time = h_opened[2]; *ns = h_armed; }
void vka_gate_poll(void) { h_say("gates looked at\n"); h_opened[0]++; h_armed += 1234567; }
void vka_gate_cpu_wait(uint64_t fence) { h_say("gates for a wait for %llu\n", (ull)fence); h_opened[1 + fence % 2]++; h_armed += 7654321; }
int vka_shadow_on(void) { return h_cfg % 7 == 2; }
PnVkbShadowHost vka_shadow_host(void) { return (PnVkbShadowHost){.device = {.memory = &V.memp, .guest_type = V.guest_type}}; }

// ---------- The replay: vka_exec.c ----------
static uint64_t h_sub;          // the fence of the submission that is replayed
static qs_cont *h_cut;          // where it is cut (g_pk)
static const uint8_t *h_ret[32];
static int h_nret;
static uint32_t *h_records;     // its count of records (vka_rg_n)
static int h_walk(const uint8_t *p, int depth) {   // exec
    for (;;) {
        op_hdr o;
        memcpy(&o, p, sizeof o);
        const uint8_t *a = p + sizeof o;
        if (h_records) ++*h_records;
        h_spend(700);
        switch (o.op) {
        case OP_END: return 0;
        case OP_JUMP: memcpy(&p, a, 8); continue;
        case OP_CALL: {
            const uint8_t *to;
            memcpy(&to, a, 8);
            h_ret[h_nret++] = p + o.size;
            int cut = h_walk(to, depth + 1);
            h_nret--;
            if (cut) return 1;
            break;
        }
        case OP_SIGNAL_EVENT: {
            p_signal_event s;
            memcpy(&s, a, sizeof s);
            uint32_t i = h_effects++ % 65536;
            h_effect[i].fence = h_sub ? h_sub : h_fence + 1;
            h_effect[i].word = (uint32_t)((uintptr_t)s.val - (uintptr_t)AT) / 64;
            h_effect[i].mode = s.mode;
            h_effect[i].value = s.value;
            h_say("  signal %p %u %u\n", (const void *)s.val, s.mode, s.value);
            vka_event_replayed(s.val, s.mode, s.value);
            break;
        }
        case OP_WAIT_EVENT: case OP_WAIT_SYNC:
            if (h_cut && !vka_wait_pass(o.op, a, p)) {
                h_say("  cut at a wait, %d deep\n", h_nret);
                h_cut->p = p + o.size;
                h_cut->nret = h_nret;
                memcpy(h_cut->ret, h_ret, sizeof h_ret[0] * (size_t)h_nret);
                return 1;
            }
            h_say("  a wait passes\n");
            break;
        default: { uint64_t tag; memcpy(&tag, a, 8); h_say("  record %u: %llu\n", o.op, (ull)tag); }
        }
        p += o.size;
    }
}
static int h_replay(const uint8_t *handle, uint64_t fence, qs_cont *cut) {
    h_sub = fence;
    h_cut = cut;
    h_nret = 0;
    return h_walk(handle, 0);
}
void vka_rp_exec(const uint8_t *handle, uint64_t fence) { h_say(" exec, %llu\n", (ull)fence); h_replay(handle, fence, NULL); }
int vka_rp_exec_pk(const uint8_t *handle, uint64_t fence, qs_cont *out) { h_say(" exec that may park, %llu\n", (ull)fence); return h_replay(handle, fence, out); }
int vka_rp_resume(const qs_cont *from, uint64_t fence, qs_cont *out) {
    qs_cont c = *from;
    int cut;
    h_say(" goes on, %llu, %d deep\n", (ull)fence, c.nret);
    h_sub = fence;
    h_cut = out;
    h_nret = c.nret;
    memcpy(h_ret, c.ret, sizeof h_ret[0] * (size_t)c.nret);
    cut = h_walk(c.p, c.nret);
    for (int i = c.nret - 1; !cut && i >= 0; i--) { h_nret = i; cut = h_walk(c.ret[i], i); }
    return cut;
}
static _Atomic uint64_t h_committed, h_forgotten;
void vka_exec_sub_frame(uint64_t f) { h_say(" of frame %llu\n", (ull)f); }
void vka_rp_gate(uint64_t g, VkEvent ev) { h_say("  gated by %llu, event %llu\n", (ull)g, (ull)(uintptr_t)ev); }
void vka_rp_sub_begin(uint64_t reserved) { vka_tf_q.mode = (int32_t)(h_now[h_me] / 700 % 5); h_say(" begin %llu\n", (ull)reserved); }
void vka_rp_sub_cont(int on) { h_say(" goes on: %d\n", on); }
uint64_t vka_rp_sub_commit(uint64_t reserved) {
    uint64_t f = reserved ? reserved : ++h_fence;
    h_say(" commit %llu\n", (ull)reserved);
    h_spend(1500);
    atomic_store(&h_queued, f);
    atomic_store(&h_committed, f);
    return f;
}
uint64_t vka_rp_sub_commit_sig(uint64_t reserved, uint64_t signal) {
    h_say(" commit %llu, signals %llu, transform feedback %d\n", (ull)reserved, (ull)signal, vka_tf_q.mode);
    h_spend(1500);
    if (signal) atomic_store(&h_queued, signal);
    atomic_store(&h_committed, reserved);
    return reserved;
}
void vka_rp_queue_activate(uint64_t serial) { h_say("queue %llu\n", (ull)serial); }
void vka_rp_queue_forget(uint64_t serial) { h_held(); h_say("queue %llu forgotten\n", (ull)serial); h_spend(300); atomic_fetch_add(&h_forgotten, 1); }
void vka_rp_prog_forget(const prog_t *p, uint64_t serial) { h_say("program %p forgotten, %llu\n", (const void *)p, (ull)serial); h_spend(300); }
void vka_rp_set_queue_origin(int on) { h_say(" origin %d\n", on); }
int vka_rg_begin(uint64_t queue, uint64_t sub, const uint64_t *h, uint32_t n, void *twins) {
    h_say(" compared? %llu %llu, %u handles%s%s\n", (ull)queue, (ull)sub, n, h && n ? "" : " (none)", twins ? ", copies" : "");
    return sub % 3 == 0;
}
void vka_rg_enter(uint64_t sub, uint32_t *count) { h_say(" compared from %llu: %u\n", (ull)sub, *count); h_records = count; }
void vka_rg_commit(int parked) { h_say(" compared, %u records, %d\n", *h_records, parked); }
void vka_rg_leave(int parked) { h_say(" compared, %d\n", parked); h_records = NULL; }

// ---------- Presents: vka_present.c, vka_tex.c ----------
static uint64_t h_ticket;
static uint64_t h_next_ticket(void) {   // the worker's lines come every 300, but not while the game's thread wakes from a wait that they count
    if (h_hold) return h_ticket += h_ticket % 300 == 299 ? 2 : 1;
    return h_ticket += R(3) ? 1 : 300 - h_ticket % 300;
}
uint64_t vka_present_reserve(void) { return h_next_ticket(); }
static void h_present(const tex_t *t, double period, const int crop[4]) {
    h_say("present: texture %llu at %p of %p + %lld, %d x %d, %.3f", (ull)t->serial, (const void *)t->mem, (const void *)t->pool, (long long)t->off, (int)t->d.width, (int)t->d.height, period);
    if (crop) h_say(", crop %d %d %d %d", crop[0], crop[1], crop[2], crop[3]);
}
void vka_present_fill(uint64_t tk, const tex_t *t, double period_s, const int crop[4], struct vka_img *pin) {
    h_held();
    h_present(t, period_s, crop);
    h_say(", ticket %llu, pin %p\n", (ull)tk, (void *)pin);
    h_spend(30000000);
}
uint64_t vka_present_inline(const tex_t *t, double period_s, const int crop[4]) { h_present(t, period_s, crop); h_say(", inline\n"); return h_next_ticket(); }
vka_img *vka_tex_acquire_tex(const tex_t *t) { h_say("pinned %llu\n", (ull)t->serial); return t->serial % 4 ? (vka_img *)(uintptr_t)(0x1000 + t->serial * 16) : NULL; }

// ---------- rt-nvn's, and what the worker gives them ----------
void __real_pn_nvn_job_release(PnNvnJob *j);
void __wrap_pn_nvn_job_release(PnNvnJob *j) {
    h_say("job given back: %d handles, %d waits%s\n", j->nh, j->nws, j->failed ? ", failed" : "");
    __real_pn_nvn_job_release(j);
    if (h_me == REPLAY) { atomic_store(&h_reads, 0); atomic_fetch_add(&h_back, 1); }
}
struct PnNvnTwins *__real_pn_nvn_twin_begin(int (*bad)(const void *), int mode, const void *types, uint32_t type, int shadow, uint64_t frame, const uint8_t **h, int n);
struct PnNvnTwins *__wrap_pn_nvn_twin_begin(int (*bad)(const void *), int mode, const void *types, uint32_t type, int shadow, uint64_t frame, const uint8_t **h, int n) {
    h_say(" copies: %d, type %u with %#x, shadow %d, frame %llu, %d handles, %d%d\n", mode, type, ((const VkMemoryType *)types)[type].propertyFlags, shadow, (ull)frame, n, bad(AT), bad(AT + 1));
    return __real_pn_nvn_twin_begin(bad, mode, types, type, shadow, frame, h, n);
}
void __real_pn_nvn_twin_end(struct PnNvnTwins *t);
void __wrap_pn_nvn_twin_end(struct PnNvnTwins *t) { h_say(" copies end%s\n", t ? "" : " (none)"); __real_pn_nvn_twin_end(t); }

// ---------- The game ----------
static int h_burst;     // what it gave the worker since it last waited for it
static void h_clocks(uint64_t more) {
    uint64_t a = atomic_load(&h_now[GAME]), b = atomic_load(&h_now[REPLAY]);
    atomic_store(&h_now[GAME], (a > b ? a : b) + more);
    atomic_store(&h_now[REPLAY], (a > b ? a : b) + more);
}
// The worker is at its timed wait, or has given everything back and sleeps (it looks at the clock `reads` times before)
static int h_quiet(int reads) { return h_waits_there() || (atomic_load(&h_given) == atomic_load(&h_back) && atomic_load(&h_reads) >= reads); }
static uint64_t h_submit(uint64_t queue, const uint8_t *const *handles, int n) {
    uint64_t last = h_fence, f;
    gpb_queue_activate(queue);
    gpb_set_queue_origin_lower_left((int)(queue % 3));
    gpb_sub_begin();
    for (int i = 0; i < n; i++) gpb_exec(handles[i]);
    f = gpb_sub_commit();
    if (f != last && vka_worker_on()) atomic_fetch_add(&h_given, 1);
    h_say("submission %llu on queue %llu\n", (ull)f, (ull)queue);
    h_burst++;
    return f;
}
// Waits until the worker has done what it can: an empty submission on a queue of its own comes after everything else
static void h_settle(void) {
    if (!vka_worker_on()) return;
    uint64_t f = h_submit(999, NULL, 0);
    for (;; h_pause()) {
        if (!h_quiet(2)) continue;
        if (atomic_load(&h_committed) >= f || !h_waits_there()) break;
        atomic_fetch_add(&h_let, 1);
    }
    h_clocks(0);
    h_burst = 0;
    h_say("settled: %llu jobs not done, GPU %llu of %llu\n", (ull)(h_given - h_back), (ull)h_done, (ull)h_queued);
}
static void h_look(uint64_t ns) {   // time goes by and the worker looks at its parks once
    h_clocks(ns);
    if (!vka_worker_on() || !h_waits_there()) return;
    atomic_fetch_add(&h_let, 1);
    while (!h_quiet(1)) h_pause();
    h_clocks(0);
}
static uint8_t *h_record(uint8_t *p, uint32_t op, const void *payload, uint32_t n) {
    op_hdr o = {.op = op, .size = 8 + n};
    memcpy(p, &o, 8);
    memcpy(p + 8, payload, n);
    return p + 8 + n;
}
static const uint8_t *h_commands(int depth) {
    static uint64_t tag;
    uint8_t *start = h_list, *p = start;
    h_list += LIST;
    if (h_list > AT + ALL) { h_say("no room for more lists\n"); abort(); }
    for (int n = (int)R(6); n > 0; n--) {
        uint64_t w = R(WORDS);
        switch (R(9)) {
        case 0: case 1: {
            p_signal_event s = {h_word(w), R(4) == 0, 1};
            h_plan[w]++;
            if (!s.mode) s.value = h_plan[w];
            p = h_record(p, OP_SIGNAL_EVENT, &s, sizeof s);
            break;
        }
        case 2: case 3: {
            p_wait_event e = {R(40) ? h_word(w) : NULL, R(3) != 0, h_plan[w] + (R(3) == 0)};
            p = h_record(p, OP_WAIT_EVENT, &e, sizeof e);
            break;
        }
        case 4: case 5: {
            PnNvnSync *s = h_sync(R(SYNCS));
            p = h_record(p, R(2) ? OP_WAIT_SYNC : OP_FENCE_SYNC, &s, sizeof s);
            break;
        }
        case 6: if (depth < 4) { const uint8_t *to = h_commands(depth + 1); p = h_record(p, OP_CALL, &to, sizeof to); break; } /* fallthrough */
        default: tag++; p = h_record(p, OP_SCISSOR, &tag, sizeof tag);
        }
    }
    if (depth < 4 && !R(6)) { const uint8_t *to = h_commands(depth + 1); h_record(p, OP_JUMP, &to, sizeof to); }
    else h_record(p, OP_END, NULL, 0);
    return start;
}
static void h_wait_fence(uint64_t queue, uint64_t fence) {
    h_stuck = 0;
    gpb_queue_wait_fence(queue, fence);
    if (fence && vka_worker_on() && !h_stuck && (h_cfg % 11 == 3 || h_config.dev.event_wait)) atomic_fetch_add(&h_given, 1);
    h_burst++;
}
static void h_game_submits(void) {
    const uint8_t *h[4];
    int n = (int)R(4);
    for (int i = 0; i < n; i++) h[i] = R(30) ? h_commands(0) : (const uint8_t *[]){NULL, (const uint8_t *)1, AT + ALL}[vka_worker_on() ? R(3) : 0];
    if (!vka_worker_on()) for (int i = 0; i < n; i++) if (!h[i]) h[i] = h_commands(0);   // (inline they go to the replay as they are)
    h_submit(1 + R(5), h, n);
}
static void h_game_presents(void) {
    tex_t t;
    int crop[4] = {(int)R(9), (int)R(9), (int)R(900), (int)R(900)};
    memset(&t, 0, sizeof t);
    t.serial = R(50);
    t.mem = AT + R(ALL);
    t.off = (int64_t)R(5000);
    t.d.width = (int)R(2000);
    t.d.height = (int)R(2000);
    h_say("presented: %llu\n", (ull)gpb_present(&t, (double)R(3) / 60, R(2) ? crop : NULL));
    memset(&t, 0xff, sizeof t);   // (the game's again)
}
static void h_gpu_goes_on(void) {
    uint64_t to = h_done + R(h_queued - h_done + 1);
    for (; h_landed < h_effects && h_effect[h_landed % 65536].fence <= to; h_landed++) {
        volatile uint32_t *w = h_word(h_effect[h_landed % 65536].word);
        uint32_t v = h_effect[h_landed % 65536].value;
        *w = h_effect[h_landed % 65536].mode ? *w + v : v;
    }
    atomic_store(&h_done, to);
}
static void h_has_to_wait(int presents) {   // the game's thread comes to the bound of the queue, and the last one waits
    h_settle();
    atomic_store(&h_met, 0);
    h_hold = vka_worker_on();
    int most = h_cfg % 11 == 3 ? 1 : h_config.dev.worker_frames > 0 ? (int)h_config.dev.worker_frames : 1;
    if (presents) for (int i = 0; i <= most; i++) h_game_presents();
    else {
        uint64_t all = atomic_load(&h_forgotten) + 257;
        for (int i = 0; i <= 256; i++) gpb_queue_forget(2000 + (uint64_t)i);
        while (atomic_load(&h_forgotten) < all) h_pause();   // (the queue has room again)
    }
    h_settle();
    h_hold = 0;
}
static void h_many_queues(void) {   // every queue parked with as much behind it as it may have, then more; twice, so the places are used again
    for (int round = 0; round < 2; round++) {
        for (uint64_t q = 1; q <= 18; q++) {
            uint8_t *list = h_list;
            p_wait_event e = {h_word(0), 1, h_plan[0] + 1000};
            h_list += LIST;
            h_record(h_record(list, OP_WAIT_EVENT, &e, sizeof e), OP_END, NULL, 0);
            for (int i = 0; i < (q == 3 ? 260 : 120); i++) { h_submit(100 + q, (const uint8_t *[]){list}, i % 2); if (h_burst > 150) h_settle(); }
        }
        h_game_presents();
        h_settle();
    }
}
static void h_game_step(void) {
    uint64_t w = R(WORDS);
    int kind = (int)R(40);
    if (kind < 20) h_game_submits();
    else if (kind < 22) h_wait_fence(1 + R(5), R(6) ? h_fence - R(h_fence < 8 ? h_fence + 1 : 8) : 0);
    else {
        h_settle();
        switch (kind) {
        case 22: case 23: case 24: case 25:   // the CPU signals an event, or only writes its word
            *h_word(w) = h_plan[w] += R(2);
            h_say("the CPU writes %u to %p\n", h_plan[w], (const void *)h_word(w));
            if (R(3)) gpb_event_cpu_signal();
            h_look(0);
            break;
        case 26: case 27: case 28: h_gpu_goes_on(); h_look(0); break;
        case 29: case 30: {   // a CPU thread blocks on a fence
            uint64_t f = h_fence - R(h_fence < 20 ? h_fence + 1 : 20);
            int was = vka_worker_cpu_wait(f), two = R(3) ? 0 : vka_worker_cpu_wait(f + 1);
            h_say("blocked on %llu: %d %d\n", (ull)vka_worker_cpu_blocked(), was, two);
            for (int i = (int)R(8); i > 0; i--) h_look(700000);
            vka_worker_cpu_wait_end(two);
            h_say("blocked on %llu\n", (ull)vka_worker_cpu_blocked());
            vka_worker_cpu_wait_end(was);
            break;
        }
        case 31: h_look(R(3) ? R(50) * 1000000 : 201000000); break;
        case 32: case 33: case 34: h_game_presents(); h_frame++; break;
        case 35: if (R(3)) gpb_queue_forget(1 + R(5)); else gpb_prog_forget((const prog_t *)(AT + 64 * R(900)), R(9)); break;
        case 36: if (!R(3)) vka_qtrace_dump(); break;
        case 37: h_has_to_wait(R(4) != 0); break;
        case 38: if (!R(3)) atomic_store(&h_live.aff_replay, (uint32_t)R(3) * 64); else if (!R(3)) atomic_store(&h_live.aff_all, (uint32_t)R(3) * 15); break;
        default: h_say("outside a replay: %d\n", vka_wait_pass(OP_WAIT_EVENT, &(p_wait_event){h_word(w), 0, 12345}, AT)); vka_event_replayed(h_word(w), 0, 5); break;
        }
        h_settle();
    }
    if (h_burst > 100 || !R(3)) h_settle();
}
static void h_run(void) {
    char name[40];
    for (int i = 0; i < 2; i++) {
        snprintf(name, sizeof name, "%d-%s", h_cfg, i == GAME ? "game" : "worker");
        if (!(h_out[i] = fopen(name, "w"))) { perror(name); _exit(2); }
        setvbuf(h_out[i], NULL, _IOLBF, 4096);
        h_now[i] = 5000000000;
    }
    if (mmap(AT, ALL, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON | MAP_FIXED, -1, 0) != AT) { perror("mmap"); _exit(2); }
    h_seed = 88172645463325252ull + (uint64_t)h_cfg * 0x9E3779B97F4A7C15ull;
    for (int i = 0; i < 8; i++) h_rnd();
    h_list = AT + 65536;
    h_config.dev.worker_enabled = h_cfg % 13 != 5;
    h_config.dev.worker_frames = (uint32_t)(h_cfg % 4);
    h_config.dev.event_wait = h_cfg % 5 == 1 ? 0 : h_cfg % 5 == 2 ? 2 : 1;
    h_config.dev.event_log = h_cfg % 3 ? 400 : 0;
    h_config.dev.qs_trace = (const uint32_t[]){0, 512, 40, 100000}[h_cfg / 2 % 4];
    atomic_store(&h_live.nvn_record_twin, h_cfg % 4 - 1);
    atomic_store(&h_live.present_by_storage, h_cfg % 3 != 1);
    V.guest_type = (uint32_t)(h_cfg % 3);
    for (uint32_t i = 0; i < 3; i++) V.memp.memoryTypes[i].propertyFlags = i == 1 ? 15 : 7;
    h_no_thread = h_cfg % 13 == 6;
    h_ticket = R(300);

    gpb_event_cpu_signal();   // before there is a worker
    h_say("blocks before there is a worker: %d\n", vka_worker_cpu_wait(5));
    gpb_queue_activate(1);
    if (h_cfg % 6 == 4) {   // no memory for the scheduler's store, then there is
        h_no_memory = 1;
        h_game_submits();
        h_wait_fence(2, 1);
        h_no_memory = 0;
    }
    if (h_cfg % 20 == 9) h_many_queues();
    for (int i = 0; i < 250; i++) h_game_step();
    h_settle();
    for (int kind = 0; kind <= 15; kind++) for (uint32_t a = 0; a < 9; a++) vka_qtrace(kind, a % 3, 1000 + a, a % 2 ? 2000 + a : 0, a == 8 ? 0xffffffff : a, a + 1, a + 2, a + 3, a % 4 ? h_word(a) : NULL);
    vka_qtrace_dump();
    h_game_presents();   // (nothing stays parked)
    h_settle();
    uint64_t room = 0, sub = 0;
    vka_worker_waits(&room, NULL);
    vka_worker_waits(NULL, &sub);
    h_say("worker %d: the game waited %llu ns, submissions %llu ns, of it on the CPU %llu\n", vka_worker_on(), (ull)room, (ull)sub, (ull)vka_worker_sub_cpu());
    fflush(h_out[GAME]);
    fflush(h_out[REPLAY]);
}
int main(int argc, char **argv) {
    int n = argc > 1 ? atoi(argv[1]) : 1, running = 0, bad = 0, r;
    for (h_cfg = 0; h_cfg < n || running; h_cfg++) {
        if (h_cfg < n) {
            pid_t p = fork();
            if (p < 0) { perror("fork"); return 2; }
            if (!p) { alarm(100); h_run(); _exit(0); }
            if (++running < 8) continue;
        }
        if (wait(&r) < 0) { perror("wait"); return 2; }
        running--;
        bad |= r;
    }
    if (bad) fprintf(stderr, "a configuration ended with %#x\n", bad);
    return bad != 0;
}
