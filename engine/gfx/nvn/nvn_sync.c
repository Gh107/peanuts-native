// NVN syncs, events and queue objects (submit is in nvn_present.c)
#include "nvn_internal.h"

// ---------- Sync / events ----------
// a sync pointer below 0x10000 (a NULL NVNsync the game passes to SyncWait, QueueWaitSync or QueueFenceSync) is no sync object: the host
// would read or write through it and fault. An earlier port of Mario + Rabbids Sparks of Hope crashed this way after a battle; the
// guest cause is not known. The call passes as a sync that has nothing to wait for (below), is logged once per function with its guest caller, and is counted
_Atomic uint64_t nvn_sync_low_n;   // calls with a sync pointer below 0x10000, all three functions together (diagnostics)
static int sync_low(const char *fn, const void *s, int which, uint64_t ra) {
    static _Atomic int seen[3];
    if ((uintptr_t)s >= 0x10000) return 0;
    atomic_fetch_add_explicit(&nvn_sync_low_n, 1, memory_order_relaxed);
    if (!atomic_exchange_explicit(&seen[which], 1, memory_order_relaxed)) {
        module_t *m = module_of((void *)ra);
        LOG("[RED] [nvn] %s: the sync pointer is %p, not a sync object: the call passes (guest caller %s+%#llx)", fn, s, m ? m->name : "?",
            m ? (unsigned long long)(ra - (uint64_t)m->base) : (unsigned long long)ra);
    }
    return 1;
}

NVN(nvnSyncInitialize, NVNboolean, NVNsync *s, NVNdevice *d) { (void)d; *(sync_t *)s = (sync_t){MAGIC('S', 'Y', 'N', 'C'), 0, 0}; return 1; }
NVN(nvnSyncFinalize, void, NVNsync *s) { sync_t *o = (sync_t *)s; if (o->magic == MAGIC('S', 'Y', 'N', 'C') && o->fenced == 3) nvn_gl_sync_free(o->fence); o->magic = 0; }   // a GL fence's handle
// GL interop (see TextureBuilderSetGLTextureName). main+0x972d40 (NARUTO X BORUTO Ultimate Ninja STORM CONNECTIONS 1.70) calls it on the GL thread right after its
// glFenceSync and glFlush, with a pointer to a 32-bit status it does not read, then waits on the sync with QueueWaitSync before the NVN pass that draws the GL texture
NVN_NOPROTO(nvnSyncInitializeFromFencedGLSync, NVNboolean, NVNsync *s, NVNdevice *d, const void *glsync, int32_t *status) {
    (void)d; sync_t *o = (sync_t *)s;
    if (o->magic == MAGIC('S', 'Y', 'N', 'C') && o->fenced == 3) nvn_gl_sync_free(o->fence);   // (the game initializes its two syncs again every frame)
    uint64_t h = glsync ? nvn_gl_sync_from_gl(glsync) : 0;
    *o = (sync_t){MAGIC('S', 'Y', 'N', 'C'), h ? 3u : 0u, h};
    if (status) *status = 0;
    return h != 0;
}
// A GLsync handle for the GL layer (glWaitSync / glClientWaitSync / glDeleteSync take it) that is signalled when the sync's NVN fence has completed. main+0x973984 calls it
// after QueueFenceSync on the pass that read the GL texture, then glWaitSync on the result: the next GL frame does not draw into the texture before NVN has read it
NVN_NOPROTO(nvnSyncCreateGLSync, int32_t, const NVNsync *s, uint64_t *glsync) {
    const sync_t *o = (const sync_t *)s;
    if (!glsync) return 1;
    *glsync = o->magic == MAGIC('S', 'Y', 'N', 'C') && (o->fenced == 1 || o->fenced == 2) ? nvn_gl_sync_to_gl(o->fence, o->fenced) : 0;
    if (!*glsync) { static int once; if (!once++) LOG("[RED] [nvn] SyncCreateGLSync on a sync with no NVN fence (fenced %u): no GL sync", o->fenced); }
    return *glsync ? 0 : 1;
}

NVN(nvnSyncSetDebugLabel, void, NVNsync *s, const char *l) { (void)s; (void)l; }
// Fence = "all commands previously submitted to the queue have completed": record the fence value of the most recent submit
NVN(nvnQueueFenceSync, void, NVNqueue *q, NVNsync *s, NVNsyncCondition c, int f) {
    if (sync_low("nvnQueueFenceSync", s, 0, (uint64_t)__builtin_return_address(0))) return;   // a NULL sync is not written
    (void)q; (void)c; (void)f; ((sync_t *)s)->fenced = 1; ((sync_t *)s)->fence = gpb_last_fence();
}
// A sync object that was never fenced waits until timeout, as on a real device; a fenced one is released only after the GPU has actually completed up to that fence value
// A GPU-side wait on a sync. A sync not fenced yet (fenced later by another thread) is not waited for here; logged once
// The Android replay (vka_worker.c) orders the queue's later work after the fence's submission; a sync not fenced yet passes at once, as a snapshot of nothing to wait for (the
// SDK's semantics: DRAGON BALL Sparking! ZERO waits on its own queue before that queue's first fence of the sync, upstream 9b69d27d)
NVN(nvnQueueWaitSync, NVNboolean, NVNqueue *q, const NVNsync *s) {
    if (sync_low("nvnQueueWaitSync", s, 1, (uint64_t)__builtin_return_address(0))) return 1;   // a NULL sync has nothing to wait for
    const sync_t *o = (const sync_t *)s; static int once;
    if (!o->fenced) { if (!once++) LOG("[nvn] QueueWaitSync: the sync object has no fence yet: the wait passes"); return 1; }
    // a GL fence (SyncInitializeFromFencedGLSync): the commands recorded after this wait read what GL drew, so this thread records them only once GL has finished
    // (a CPU wait; the console waits on the GPU)
    if (o->fenced == 3) { if (!nvn_gl_sync_wait(o->fence, UINT64_MAX)) { static int r; if (!r++) LOG("[RED] [nvn] QueueWaitSync: waiting for a GL fence failed: the queue goes on"); } return 1; }
    pthread_mutex_lock(&g_sub_mu); gpb_queue_wait_fence(((const queue_t *)q)->serial, o->fence); pthread_mutex_unlock(&g_sub_mu);
    return 1;
}
_Atomic uint64_t g_sync_ns;
// SyncWait's answers by kind, and QueueFinish calls, for diagnostics (vka_draw.c, DM_VK_DISP_OBJ): [0] already signaled, [1] satisfied after a wait, [2] timed out on a fenced
// sync, [3] a sync never fenced (already signaled at once), [4] QueueFinish   //
_Atomic uint64_t nvn_sync_wait_n[5];
NVN(nvnSyncWait, NVNsyncWaitResult, const NVNsync *s, uint64_t timeout) {
    if (sync_low("nvnSyncWait", s, 2, (uint64_t)__builtin_return_address(0))) return NVN_SYNC_WAIT_RESULT_ALREADY_SIGNALED;   // a NULL sync is already signaled
    const sync_t *o = (const sync_t *)s;
    if (!o->fenced) { atomic_fetch_add_explicit(&nvn_sync_wait_n[3], 1, memory_order_relaxed); return NVN_SYNC_WAIT_RESULT_ALREADY_SIGNALED; }
    if (o->fenced == 3) return nvn_gl_sync_wait(o->fence, timeout) ? NVN_SYNC_WAIT_RESULT_CONDITION_SATISFIED : NVN_SYNC_WAIT_RESULT_TIMEOUT_EXPIRED;   // a GL fence (GL interop)
    int (*w)(uint64_t, uint64_t) = o->fenced == 2 ? gpb_wait_acq : gpb_wait;
    if (w(o->fence, 0)) { atomic_fetch_add_explicit(&nvn_sync_wait_n[0], 1, memory_order_relaxed); return NVN_SYNC_WAIT_RESULT_ALREADY_SIGNALED; }
    uint64_t t0 = now_ns(); int ok = w(o->fence, timeout); atomic_fetch_add(&g_sync_ns, now_ns() - t0);   // the frame's blocked SyncWait time (@sync_ms)
    atomic_fetch_add_explicit(&nvn_sync_wait_n[ok ? 1 : 2], 1, memory_order_relaxed);
    return ok ? NVN_SYNC_WAIT_RESULT_CONDITION_SATISFIED : NVN_SYNC_WAIT_RESULT_TIMEOUT_EXPIRED;
}
NVN(nvnEventBuilderSetDefaults, void, NVNeventBuilder *b) { memset(b, 0, sizeof(ev_builder_t)); }
NVN(nvnEventBuilderSetStorage, void, NVNeventBuilder *b, const NVNmemoryPool *p, int64_t off) { *(ev_builder_t *)b = (ev_builder_t){(const pool_t *)p, off}; }
NVN(nvnEventInitialize, NVNboolean, NVNevent *e, const NVNeventBuilder *b) {
    const ev_builder_t *s = (const ev_builder_t *)b;
    if (!s->pool || !s->pool->mem) { LOG("[RED] EventInitialize has no storage"); return 0; }
    *(ev_t *)e = (ev_t){MAGIC('E', 'V', 'N', 'T'), (uint32_t *)(s->pool->mem + s->off), s->pool, s->off}; return 1;
}
NVN(nvnEventFinalize, void, NVNevent *e) { ((ev_t *)e)->magic = 0; }
NVN(nvnEventGetValue, uint32_t, const NVNevent *e) { return *(volatile uint32_t *)((const ev_t *)e)->val; }
NVN_NOPROTO(nvnEventGetMemoryPool, const NVNmemoryPool *, const NVNevent *e) { return (const NVNmemoryPool *)((const ev_t *)e)->pool; }
NVN_NOPROTO(nvnEventGetMemoryOffset, int64_t, const NVNevent *e) { return ((const ev_t *)e)->off; }
static void ev_signal(const ev_t *e, int mode, uint32_t v) { if (mode == NVN_EVENT_SIGNAL_MODE_ADD) *(volatile uint32_t *)e->val += v; else *(volatile uint32_t *)e->val = v; }
NVN(nvnEventSignal, void, NVNevent *e, NVNeventSignalMode m, uint32_t v) { ev_signal((const ev_t *)e, m, v); gpb_event_cpu_signal(); }

// ---------- Queue ----------
#define QB(b) ((queue_builder_t *)(b))
NVN(nvnQueueBuilderSetDefaults, void, NVNqueueBuilder *b) {
    NVNdevice *dev = QB(b)->dev; memset(b, 0, sizeof(queue_builder_t)); QB(b)->dev = dev;
    QB(b)->cmd_sz = 65536; QB(b)->comp_sz = 262144; QB(b)->ctl_sz = 16384; QB(b)->flush = 4096;   // Device defaults
}
NVN(nvnQueueBuilderSetDevice, void, NVNqueueBuilder *b, NVNdevice *d) { QB(b)->dev = d; }
NVN(nvnQueueBuilderSetFlags, void, NVNqueueBuilder *b, int f) { QB(b)->flags = f; }
NVN(nvnQueueBuilderSetCommandMemorySize, void, NVNqueueBuilder *b, size_t n) { QB(b)->cmd_sz = n; }
NVN(nvnQueueBuilderSetComputeMemorySize, void, NVNqueueBuilder *b, size_t n) { QB(b)->comp_sz = n; }
NVN(nvnQueueBuilderSetControlMemorySize, void, NVNqueueBuilder *b, size_t n) { QB(b)->ctl_sz = n; }
NVN(nvnQueueBuilderSetCommandFlushThreshold, void, NVNqueueBuilder *b, size_t n) { QB(b)->flush = n; }
// Queue memory: the sum of the command + compute + control blocks rounded to 4 KiB (the host does not use it; the game only needs to allocate this size)
NVN(nvnQueueBuilderGetQueueMemorySize, size_t, const NVNqueueBuilder *b) {
    const queue_builder_t *o = (const queue_builder_t *)b;
    return (o->cmd_sz + o->comp_sz + o->ctl_sz + 4095) & ~(size_t)4095;
}
NVN(nvnQueueBuilderSetQueueMemory, void, NVNqueueBuilder *b, void *m, size_t n) { QB(b)->mem = m; QB(b)->mem_sz = n; }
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
NVN(nvnQueueGetError, NVNqueueGetErrorResult, NVNqueue *q, NVNqueueErrorInfo *info) {
    (void)q; if (info) memset(info, 0, sizeof *info); return NVN_QUEUE_GET_ERROR_RESULT_GPU_NO_ERROR;
}
NVN(nvnQueueFlush, void, NVNqueue *q) { (void)q; }
NVN(nvnQueueResetMemoryUsageCounts, void, NVNqueue *q) { (void)q; }   // the host keeps no queue memory totals (GetTotal*MemoryUsed), so there is nothing to reset; Village in the Shade calls it every frame
NVN(nvnQueueFinish, void, NVNqueue *q) { (void)q; atomic_fetch_add_explicit(&nvn_sync_wait_n[4], 1, memory_order_relaxed); gpb_finish(); }
NVN_NOPROTO(nvnEventBuilderGetMemoryPool, NVNmemoryPool *, const NVNeventBuilder *b) { return (NVNmemoryPool *)((const ev_builder_t *)b)->pool; }
NVN_NOPROTO(nvnEventBuilderGetMemoryOffset, int64_t, const NVNeventBuilder *b) { return ((const ev_builder_t *)b)->off; }
// Queue priority: the host has one Vulkan queue
NVN_NOPROTO(nvnQueueBuilderSetQueuePriority, void, NVNqueueBuilder *b, int prio) { (void)b; (void)prio; }
// A queue NVN2 ties to a primary queue (Donkey Kong Bananza's second queue): the host executes every queue's submits in order on its one Vulkan queue, so the tie needs no work
NVN_NOPROTO(nvnQueueBuilderSetPrimaryQueue, void, NVNqueueBuilder *b, NVNqueue *primary) { (void)b; (void)primary; }
// work the host finished on the CPU: the sync object counts as signalled at once (fence 0 is always complete)
int nvn_host_signal_sync(void *nvnsync) {
    sync_t *o = nvnsync;
    if (!o || o->magic != MAGIC('S', 'Y', 'N', 'C')) return -1;
    o->fence = 0; o->fenced = 1; return 0;
}
