// NVN syncs, events and queues: crates/rt-nvn/src/syncs.rs and queues.rs. Here are the calls that log the address of the game's call, a queue's start and end, and what the
// syncs ask the host (submit is in nvn_present.c)
#include "nvn_internal.h"
#define CALLER ((uint64_t)__builtin_return_address(0))

NVN(nvnQueueFenceSync, void, NVNqueue *q, NVNsync *s, NVNsyncCondition c, int f) { (void)c; (void)f; pn_nvn_sync_fence(q ? &((queue_t *)q)->fence : NULL, (sync_t *)s, CALLER); }
NVN(nvnQueueWaitSync, NVNboolean, NVNqueue *q, const NVNsync *s) { return pn_nvn_sync_queue_wait(q, q ? &((queue_t *)q)->fence : NULL, (const sync_t *)s, CALLER); }
NVN(nvnSyncWait, NVNsyncWaitResult, const NVNsync *s, uint64_t timeout) { return (NVNsyncWaitResult)pn_nvn_sync_wait((const sync_t *)s, timeout, CALLER); }

static void queue_wait(const void *q, const sync_t *s) {
    pthread_mutex_lock(&g_sub_mu);
    gpb_queue_wait_fence(((const queue_t *)q)->serial, __atomic_load_n(&s->fence, __ATOMIC_RELAXED));
    pthread_mutex_unlock(&g_sub_mu);
}
__attribute__((constructor)) static void sync_setup(void) {
    // gpb_wait may answer at the frame's tail (DM_NVN_TAIL_RELEASE); gpb_wait_acq and gpb_finish never do
    static const PnNvnSyncHost host = {.last_fence = gpb_last_fence, .wait = gpb_wait, .wait_acquired = gpb_wait_acq, .finish = gpb_finish, .queue_wait = queue_wait, .event_written = gpb_event_cpu_signal,
                                       .gl_fence = nvn_gl_sync_from_gl, .gl_wait = nvn_gl_sync_wait, .gl_free = nvn_gl_sync_free, .gl_sync = nvn_gl_sync_to_gl};
    pn_nvn_sync_setup(&host);
}

NVN(nvnQueueInitialize, NVNboolean, NVNqueue *q, const NVNqueueBuilder *b) {
    NVNdevice *d = ((const queue_builder_t *)b)->dev;
    // NVN emits SET_WINDOW_ORIGIN / FLIP_Y into the queue's initial GPU state.
    // Changing the device origin later changes viewport construction, but does
    // not rewrite that queue state (Xenoblade 2 creates its queue first).
    *(queue_t *)q = (queue_t){MAGIC('Q', 'U', 'E', 'U'), d, 0,
                            !d || ((const dev_t_ *)d)->origin == NVN_WINDOW_ORIGIN_MODE_LOWER_LEFT, nvn_new_serial()};
    OLOG("QueueInitialize %p", (void *)q); return 1;
}
NVN(nvnQueueFinalize, void, NVNqueue *q) {
    pthread_mutex_lock(&g_sub_mu); gpb_queue_forget(((queue_t *)q)->serial); ((queue_t *)q)->magic = 0; pthread_mutex_unlock(&g_sub_mu);
}
