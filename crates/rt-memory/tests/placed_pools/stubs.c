// What the pool and segment code of vka_mem.c is built with here: threads that take turns at every lock, in an order the seed picks, and a driver that places nothing
#include <assert.h>
#include <pthread.h>
#include <semaphore.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pn_memory.h"

static uint64_t random_state;
static uint64_t below(uint64_t n) {
    random_state ^= random_state << 13; random_state ^= random_state >> 7; random_state ^= random_state << 17;
    return (random_state >> 11) % n;
}
static _Noreturn void die(const char *fmt, ...);

// ---------- Threads ----------
// One runs at a time. At a lock, an unlock and each `turn` another one may go on; who waits for a lock, a condition or the GPU cannot
enum { THREADS = 8, LOCKS = 16 };
enum { FREE_TO_RUN, FOR_LOCK, FOR_SHARE, FOR_SIGNAL, FOR_GPU, FOR_ALL };
static struct { const char *name; sem_t go; int waits, ended, idle; const void *on; uint64_t since; } threads[THREADS];
static int nthreads; static __thread int self;
static struct { const void *lock; int owner, shared; uint64_t signals; } locks[LOCKS];
static uint64_t submission; static int recording = -1;   // the submission the replay thread records, and that thread
static void check(void);
static typeof(&locks[0]) lock_of(const void *m) {
    for (int i = 0; i < LOCKS; i++) { if (!locks[i].lock) { locks[i].lock = m; locks[i].owner = -1; } if (locks[i].lock == m) return &locks[i]; }
    die("more locks than expected");
}
static int can_run(int i) {
    if (threads[i].ended) return 0;
    typeof(&locks[0]) l = threads[i].on ? lock_of(threads[i].on) : NULL;
    switch (threads[i].waits) {
        case FOR_LOCK: return l->owner < 0 && !l->shared;
        case FOR_SHARE: return l->owner < 0;
        case FOR_SIGNAL: return l->signals != threads[i].since;
        case FOR_GPU: return recording < 0 || submission != threads[i].since;
        case FOR_ALL: for (int k = 0; k < nthreads; k++) if (k != i && !threads[k].ended && !threads[k].idle) return 0; return 1;
        default: return 1;
    }
}
static void go_on(int must) {   // must: this thread cannot
    check();
    if (!must && below(4)) return;
    int can[THREADS], n = 0;
    for (int i = 0; i < nthreads; i++) if (can_run(i)) can[n++] = i;
    if (!n) {
        for (int i = 0; i < nthreads; i++) if (!threads[i].ended) printf("  %s waits (%d)\n", threads[i].name, threads[i].waits);
        die("nobody can go on");
    }
    int next = can[below((uint64_t)n)];
    if (next == self) return;
    sem_post(&threads[next].go);
    if (!threads[self].ended) while (sem_wait(&threads[self].go)) {}
}
static void turn(void) { go_on(0); }
static void wait_for(int what, const void *on, uint64_t since) {
    threads[self].waits = what; threads[self].on = on; threads[self].since = since;
    while (!can_run(self)) go_on(1);
    threads[self].waits = FREE_TO_RUN; threads[self].on = NULL;
}
static int sim_lock(const void *m) { turn(); wait_for(FOR_LOCK, m, 0); lock_of(m)->owner = self; return 0; }
static int sim_unlock(const void *m) { typeof(&locks[0]) l = lock_of(m); if (l->owner == self) l->owner = -1; else if (l->shared) l->shared--; else die("an unlock of nobody's lock"); turn(); return 0; }
static int sim_share(const void *m) { turn(); wait_for(FOR_SHARE, m, 0); lock_of(m)->shared++; return 0; }
static int sim_try_share(const void *m) { if (lock_of(m)->owner >= 0) return 1; lock_of(m)->shared++; return 0; }
static int sim_wait(const void *c, const void *m) {
    uint64_t since = lock_of(c)->signals; lock_of(m)->owner = -1;
    threads[self].idle = !strcmp(threads[self].name, "give-back"); wait_for(FOR_SIGNAL, c, since); threads[self].idle = 0;
    wait_for(FOR_LOCK, m, 0); lock_of(m)->owner = self; return 0;
}
static int sim_signal(const void *c) { lock_of(c)->signals++; return 0; }
typedef struct { void *(*run)(void *); void *arg; int me; } start_arg;
static void *thread_main(void *p) {
    start_arg a = *(start_arg *)p; free(p); self = a.me;
    while (sem_wait(&threads[self].go)) {}
    a.run(a.arg);
    threads[self].ended = 1; go_on(1);
    return NULL;
}
static int spawn(const char *name, void *(*run)(void *), void *arg) {
    start_arg *a = malloc(sizeof *a); *a = (start_arg){run, arg, nthreads}; threads[nthreads].name = name; sem_init(&threads[nthreads].go, 0, 0);
    pthread_t t; if (pthread_create(&t, NULL, thread_main, a)) abort();
    return nthreads++;
}
#define pthread_mutex_lock(m) sim_lock(m)
#define pthread_mutex_unlock(m) sim_unlock(m)
#define pthread_rwlock_wrlock(m) sim_lock(m)
#define pthread_rwlock_rdlock(m) sim_share(m)
#define pthread_rwlock_tryrdlock(m) sim_try_share(m)
#define pthread_rwlock_unlock(m) sim_unlock(m)
#define pthread_cond_wait(c, m) sim_wait(c, m)
#define pthread_cond_signal(c) sim_signal(c)
#define pthread_cond_broadcast(c) sim_signal(c)
#define pthread_create(t, attr, run, arg) (spawn("give-back", run, arg) < 0)
#define pthread_setname_np(...) ((void)0)
#define __builtin_thread_pointer() ((void *)&threads[self])

// ---------- The host and the driver ----------
#define VLOG(...) ((void)0)
#define VRED(...) ((void)0)
#define VRED_FEW(...) ((void)0)
#define VRED_ONCE(...) ((void)0)
#define MEM_CFG_BOOL(field, fallback) (fallback)
#define MEM_CFG_I32(field, fallback) (fallback)
#define MEM_CFG_I64(field, fallback) (fallback)
#define MEM_LOOKED(at, n) ((void)0)
#define DM_GAME_POOL_GIVEBACK_ASYNC 0
typedef uint64_t VkDeviceMemory, VkBuffer, VkDeviceAddress, VkDeviceSize;
typedef struct { int sType; VkBuffer buffer; } VkBufferDeviceAddressInfo;
enum { VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO };
static struct { int bda, fd_alias; uint64_t max_alloc; int dev; } V;
static struct { VkDeviceAddress (*vkGetBufferDeviceAddress)(int, const VkBufferDeviceAddressInfo *); } vk;
typedef struct { int none; } PnVkbSegDevice;   // (crates/rt-vk-backend memory/segment.rs)
static PnVkbSegDevice seg_dev(void) { return (PnVkbSegDevice){0}; }
#define pn_vkb_seg_address(dev, buffer) ((void)(dev), (void)(buffer), 0)
#define U64(handle) ((uint64_t)(handle))
static int vka_ok(void) { return 1; }
static int vka_init(void) { return 1; }
static int vka_shadow_on(void) { return 0; }
static void vka_shadow_note_read(uint64_t at, uint64_t n) { (void)at; (void)n; }
static void swap_hooks(void) {}
static uint64_t clock_ns = 1;
static uint64_t mono_ns(void) { return clock_ns; }
static uintptr_t align_to = 4096;
static uintptr_t pg_align(void) { return align_to; }
static void fb_gone(uintptr_t lo, uintptr_t hi, int back) { (void)lo; (void)hi; (void)back; }
static void mem_log(int level, const char *line) { (void)level; (void)line; }
static __thread char t_msg[512];
static pthread_rwlock_t g_rw = PTHREAD_RWLOCK_INITIALIZER;
static pthread_mutex_t g_pl = PTHREAD_MUTEX_INITIALIZER;
static uint64_t g_placed_bytes, g_placed_peak, g_placed_logged;
static _Atomic uint64_t g_place_ns, g_place_bytes, g_place_n, g_give_ns, g_lkw_rec_ns, g_lkw_oth_ns;
static __thread uint64_t t_place_bytes, t_pend_ns;
static __thread bool t_gives, t_needs;
static _Atomic uint32_t vka_seg_gen;
static int release_part(void) { return 1; }
static uint32_t tier = 1; static int trim_level;
static _Atomic int g_maps_n;
static uint32_t mem_map_pressure_pct(void) { return 0; }
static enum PnRamTier mem_ram_tier(void) { return (enum PnRamTier)tier; }
static bool mem_linger_allowed(void) { return true; }
static struct PnSegLingerCfg linger_cfg(void) { return (struct PnSegLingerCfg){PnMemChoice_PlacedMap, (uint8_t)tier, trim_level, 0, true}; }
static uint64_t part_pages = 24;   // a pool from this many pages on is placed by parts
static uint64_t part_min(void) { return part_pages * 4096; }
static uint64_t part_gran(void) { return 8 * 4096; }
static int can_place(uint64_t size) { return size != 0; }
static struct PnPoolPolicyCfg mem_pool_policy_cfg(void) {
    return (struct PnPoolPolicyCfg){.strategy = PnMemChoice_PlacedMap, .ram_tier = PnRamTier_Mid, .defer_ordinary = true, .gate_tex_on_gmem = true, .part_min_bytes = part_min(), .part_gran_bytes = part_gran()};
}
static uint64_t join_cap(void) { return 0; }
static _Atomic uint64_t g_pend_n, g_pend_ns, g_gb_pl_ns;

// ---------- The give-backs under way ----------
// crates/rt-memory pending_givebacks.rs with these threads' locks: a wait in Rust would stop them all, as only one runs at a time
static struct { uint64_t lo, hi; } pending[256]; static int npending;
static pthread_mutex_t pending_lock = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t pending_ended = PTHREAD_COND_INITIALIZER;
static bool pending_over(uint64_t lo, uint64_t hi) { for (int i = 0; i < npending; i++) if (pending[i].lo < hi && lo < pending[i].hi) return true; return false; }
static bool sim_pend_busy(uint64_t lo, uint64_t hi) { pthread_mutex_lock(&pending_lock); bool b = pending_over(lo, hi); pthread_mutex_unlock(&pending_lock); return b; }
static bool sim_pend_add(uint64_t lo, uint64_t hi) {
    pthread_mutex_lock(&pending_lock); if (npending == 256) die("more give-backs under way than expected");
    pending[npending].lo = lo; pending[npending++].hi = hi; pthread_mutex_unlock(&pending_lock); return true;
}
static void sim_pend_done(uint64_t lo, uint64_t hi) {
    pthread_mutex_lock(&pending_lock);
    for (int i = 0; i < npending; i++) if (pending[i].lo == lo && pending[i].hi == hi) { pending[i] = pending[--npending]; break; }
    pthread_cond_broadcast(&pending_ended); pthread_mutex_unlock(&pending_lock);
}
static void sim_pend_wait(uint64_t lo, uint64_t hi) {
    pthread_mutex_lock(&pending_lock); while (pending_over(lo, hi)) pthread_cond_wait(&pending_ended, &pending_lock); pthread_mutex_unlock(&pending_lock);
}
#define pn_mem_pend_busy sim_pend_busy
#define pn_mem_pend_add sim_pend_add
#define pn_mem_pend_done sim_pend_done
#define pn_mem_pend_wait sim_pend_wait

// Pages that go back to the system: how often each has gone, by its number in the simulated range (inputs.c SPACE)
static uint32_t gone[256];
static uint32_t *gone_at(uintptr_t a) { return &gone[(a - 0x40a0800000ull) >> 12 & 255]; }
static void pages_go(uintptr_t lo, uintptr_t hi) { for (uintptr_t a = lo; a < hi; a += 4096) ++*gone_at(a); }
static void *sim_mmap(uintptr_t lo, uint64_t n) {   // vka_mem_release's
    uintptr_t hi = lo + n;
    if (lock_of(&g_pl)->owner != self) die("pages go back to the system without the table's lock");
    if (pending_over(lo, hi)) die("pages go back to the system while a give-back reads them");
    pages_go(lo, hi); return (void *)lo;
}
#define PROT_NONE 0
#define MAP_FAILED ((void *)-1)
#define mmap(at, n, prot, flags, fd, offset) sim_mmap((uintptr_t)(at), n)
#define mprotect(at, n, prot) ((void)0)
#define plat_mem_name_guest(at, n) ((void)0)

// The give-back thread (crates/rt-memory ffi.rs pn_mem_linger_start), likewise: it looks whenever it has its turn, and now and then it sweeps
static const PnLingerHost *linger_host;
static void *linger_thread(void *arg) {
    for (int alone = 0;;) {
        int others = 0; for (int i = 0; i < nthreads; i++) others += i != self && can_run(i);
        alone = others ? 0 : alone + 1; if (alone > 1000) die("nobody can go on");
        threads[self].idle = 1; go_on(others != 0); threads[self].idle = 0;
        if (below(4) == 0) linger_host->sweep();
    }
    return arg;
}
static bool sim_linger_start(const PnLingerHost *host) { linger_host = host; return spawn("give-back", linger_thread, NULL) >= 0; }
#define pn_mem_linger_start sim_linger_start
static bool sim_giveback_async_enabled(int32_t set, bool hal_default) { return set < 0 ? hal_default : set != 0; }
#define pn_mem_giveback_async_enabled sim_giveback_async_enabled
static uint64_t vka_fence_last(void) { return 0; }
static uint64_t vka_done(void) { return 0; }
static int vka_hung(void) { return 0; }
static uint64_t vka_hang_ns(void) { return 0; }
static int vka_wait_done(uint64_t fence, uint64_t ns) { (void)fence; (void)ns; return 1; }
static bool frees_late(void) { return true; }
#define usleep(us) ((void)0)
static struct { bool pool_giveback_thread; } hal_defaults = {true};
#define vka_hal_defaults() (&hal_defaults)
