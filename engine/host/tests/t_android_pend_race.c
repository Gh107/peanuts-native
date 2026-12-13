// Race between a pool's give-back and the host giving the same guest range back (#1334; vka_pend.h, vka_mem.c vka_mem_release and unplace).
// Scene: thread F finalizes a pool (mtl_pool_del): its segment leaves the table under g_pl (detach: vkpd_add), g_pl is dropped, and unplace reads the range's pages and
// maps anonymous pages with those bytes back over it; at its end holes_gone takes g_pl again, then vkpd_done. Thread R is the game's UnmapPhysicalMemory: with the
// host's map lock held it calls vka_mem_release, which finds no segment (F took it out), and then the host maps inaccessible pages over the range (guest_release).
// Old order: R returned at once and mapped the range PROT_NONE while F was still reading it: SIGSEGV (SEGV_ACCERR, a read) in unplace, the #1334 crash, or F's final
// map made the range read-write again after the guest gave it back. Now vka_mem_release waits for the give-backs over its range, with g_pl dropped (F needs it to end).
// How it is staged: F stops after vkpd_add until R has entered the release, then gives R 100 ms before it reads the pages, so the order is deterministic.
// Expected: no fault, R's map comes after F's give-back ended, and the range is left inaccessible. A forked child runs the old order (no wait) and must fault, so the
// test is shown to see the race. alarm() turns a deadlock (a wait that holds g_pl) into a failure.
#include "../../gfx/vk_android/vka_pend.h"
#include <setjmp.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

enum { NPG = 4 };
static size_t PGSZ;
static uint8_t *range;
static vkpd_tab g_pend = VKPD_INIT;
static pthread_mutex_t g_pl = PTHREAD_MUTEX_INITIALIZER, g_map_lock = PTHREAD_MUTEX_INITIALIZER;
static _Atomic int detached, releasing, gave_back, seq, giveback_end, release_map, no_wait;

static void on_fault(int sig) { (void)sig; static const char m[] = "fault: the give-back read a page the host had made inaccessible\n"; write(1, m, sizeof m - 1); _exit(3); }
static void on_alarm(int sig) { (void)sig; static const char m[] = "deadlock: the release waited with a lock the give-back needs\n"; write(1, m, sizeof m - 1); _exit(4); }

static void *finalize(void *unused) {   // mtl_pool_del: uncover + detach under g_pl, then unplace_all without it
    (void)unused;
    uint64_t lo = (uintptr_t)range, hi = lo + NPG * PGSZ;
    pthread_mutex_lock(&g_pl); vkpd_add(&g_pend, lo, hi); pthread_mutex_unlock(&g_pl);
    atomic_store(&detached, 1);
    while (!atomic_load(&releasing)) usleep(100);
    usleep(100000);   // R's release finishes in this window unless it waits for this give-back
    uint8_t *t = mmap(NULL, NPG * PGSZ, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (t == MAP_FAILED) _exit(2);
    for (int p = 0; p < NPG; p++) memcpy(t + p * PGSZ, range + p * PGSZ, PGSZ);   // unplace's read of the placed pages
    if (mmap(range, NPG * PGSZ, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0) == MAP_FAILED) _exit(2);
    memcpy(range, t, NPG * PGSZ); munmap(t, NPG * PGSZ);
    pthread_mutex_lock(&g_pl); pthread_mutex_unlock(&g_pl);   // holes_gone
    atomic_store(&giveback_end, atomic_fetch_add(&seq, 1) + 1);
    vkpd_done(&g_pend, lo, hi);
    atomic_store(&gave_back, 1);
    return NULL;
}
static void release(void) {   // UnmapPhysicalMemory: g_map_lock, vka_mem_release, guest_release
    uint64_t lo = (uintptr_t)range, hi = lo + NPG * PGSZ;
    pthread_mutex_lock(&g_map_lock);
    atomic_store(&releasing, 1);
    pthread_mutex_lock(&g_pl);
    if (!atomic_load(&no_wait))
        while (vkpd_busy(&g_pend, lo, hi)) { pthread_mutex_unlock(&g_pl); vkpd_wait(&g_pend, lo, hi); pthread_mutex_lock(&g_pl); }   // pend_wait_as(lo, hi, 0, ...)
    // (the table scan: F's segment is not in it)
    pthread_mutex_unlock(&g_pl);
    if (mmap(range, NPG * PGSZ, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0) == MAP_FAILED) _exit(2);   // guest_release
    atomic_store(&release_map, atomic_fetch_add(&seq, 1) + 1);
    pthread_mutex_unlock(&g_map_lock);
}
static sigjmp_buf g_probe;
static void on_probe(int sig) { (void)sig; siglongjmp(g_probe, 1); }
static int prot_none(const volatile uint8_t *a) {   // 1 = a read of a faults (the range is inaccessible); no /proc, so it runs on the Mac too
    signal(SIGSEGV, on_probe); signal(SIGBUS, on_probe);
    int faulted = 0;
    if (!sigsetjmp(g_probe, 1)) (void)*a; else faulted = 1;
    signal(SIGSEGV, SIG_DFL); signal(SIGBUS, SIG_DFL);
    return faulted;
}
static int run(void) {
    range = mmap(NULL, NPG * PGSZ, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (range == MAP_FAILED) return 2;
    memset(range, 0x5a, NPG * PGSZ);
    signal(SIGSEGV, on_fault); signal(SIGBUS, on_fault); signal(SIGALRM, on_alarm); alarm(10);
    pthread_t f; if (pthread_create(&f, NULL, finalize, NULL)) return 2;
    while (!atomic_load(&detached)) usleep(100);
    release();
    pthread_join(f, NULL);
    alarm(0);
    int none = prot_none(range);
    printf("give-back ended: %d; give-back end %d, release map %d (expected after it); range inaccessible after both: %d\n", atomic_load(&gave_back), atomic_load(&giveback_end), atomic_load(&release_map), none);
    return atomic_load(&gave_back) && atomic_load(&giveback_end) < atomic_load(&release_map) && none == 1 ? 0 : 1;
}
int main(void) {
    PGSZ = (size_t)getpagesize();
    // The old order in a child: it must fault, or the staging no longer shows the race
    fflush(stdout);
    pid_t c = fork();
    if (c < 0) return 2;
    if (!c) { atomic_store(&no_wait, 1); _exit(run()); }
    int st = 0; waitpid(c, &st, 0);
    int seen = WIFEXITED(st) && WEXITSTATUS(st) == 3;
    printf("old order (no wait): %s\n", seen ? "faulted, as expected" : "did not fault: the staging no longer shows the race");
    int r = run();
    printf("t_android_pend_race: %s\n", !r && seen ? "ok" : "FAILED");
    return !r && seen ? 0 : 1;
}
