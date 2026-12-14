// PEANUTS: segments taken out of the placed-memory table and not yet given back (vka_mem.c "Ranges detached and not yet given back"), free of Vulkan so the unit test
// (engine/host/tests/t_android_pend_race.c) can run the same waits on threads. A give-back (vka_mem.c unplace) runs without the table's lock: it waits for the GPU, reads the
// range's protections, copies its pages and maps anonymous memory back over it. Two callers must not touch the range meanwhile: a placement over it (cover), and the
// host giving the range back (vka_mem_release, then hle_svc.c guest_release maps inaccessible pages there), which would leave the give-back reading pages the host has
// just made inaccessible (#1334: SIGSEGV in unplace) or mapping read-write pages over memory the guest has given back. Both wait for the give-backs over their range here.
// The list has its own mutex and condition: a give-back ends (vkpd_done) with no other lock held, so a waiter may hold any lock the give-back does not take
#ifndef VKA_PEND_H
#define VKA_PEND_H
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>

typedef struct { uint64_t lo, hi; } vkpd_range;
typedef struct { vkpd_range *r; int n, cap; pthread_mutex_t mu; pthread_cond_t cv; } vkpd_tab;
#define VKPD_INIT {NULL, 0, 0, PTHREAD_MUTEX_INITIALIZER, PTHREAD_COND_INITIALIZER}

static inline int vkpd_over_locked(const vkpd_tab *t, uint64_t lo, uint64_t hi) {   // caller holds t->mu
    for (int i = 0; i < t->n; i++) if (t->r[i].lo < hi && lo < t->r[i].hi) return 1;
    return 0;
}
// 1 = a give-back over some byte of [lo, hi) has not ended
static inline int vkpd_busy(vkpd_tab *t, uint64_t lo, uint64_t hi) {
    pthread_mutex_lock(&t->mu); int b = vkpd_over_locked(t, lo, hi); pthread_mutex_unlock(&t->mu);
    return b;
}
// [lo, hi) is being given back (the segment left the table). 0 = no memory for the entry: nobody will wait for this give-back
static inline int vkpd_add(vkpd_tab *t, uint64_t lo, uint64_t hi) {
    pthread_mutex_lock(&t->mu);
    if (t->n == t->cap) {
        int nc = t->cap ? 2 * t->cap : 16; vkpd_range *nr = realloc(t->r, (size_t)nc * sizeof *nr);
        if (!nr) { pthread_mutex_unlock(&t->mu); return 0; }
        t->r = nr; t->cap = nc;
    }
    t->r[t->n++] = (vkpd_range){lo, hi};
    pthread_mutex_unlock(&t->mu);
    return 1;
}
// The give-back of [lo, hi) ended: its waiters go on
static inline void vkpd_done(vkpd_tab *t, uint64_t lo, uint64_t hi) {
    pthread_mutex_lock(&t->mu);
    for (int i = 0; i < t->n; i++) if (t->r[i].lo == lo && t->r[i].hi == hi) { t->r[i] = t->r[--t->n]; break; }
    pthread_cond_broadcast(&t->cv); pthread_mutex_unlock(&t->mu);
}
// Until no give-back over [lo, hi) is left. The caller holds no lock a give-back takes (vka_mem.c: not g_pl, not g_rw)
static inline void vkpd_wait(vkpd_tab *t, uint64_t lo, uint64_t hi) {
    pthread_mutex_lock(&t->mu);
    while (vkpd_over_locked(t, lo, hi)) pthread_cond_wait(&t->cv, &t->mu);
    pthread_mutex_unlock(&t->mu);
}
#endif
