// The game: syncs, events and queues made, used, finalized and made again in the same places, in a random order that is the same in every run. The argument: a seed
enum { STEPS = 400000, EVENTS = 8, QUEUES = 4, POOLS = 3, WORDS = 64 };
static void *find(const char *name) {
    num(0x100); for (const char *c = name; *c; c++) num((uint64_t)*c);
    for (const nvn_impl *i = __start_swnvn; i < __stop_swnvn; i++) if (!strcmp(i->name, name)) return i->fn;
#ifdef NEW
    return rust_named(name);
#else
    die(name);
#endif
}
#define CALL(name, ...) ((NVNT_nvn##name)find("nvn" #name))(__VA_ARGS__)
#define NEWER(name, ret, types, ...) ((ret (*)types)find("nvn" #name))(__VA_ARGS__)
static union { NVNevent game; ev_t e; } events[EVENTS]; static union { NVNeventBuilder game; ev_builder_t b; } eb[2];
static union { NVNqueue game; queue_t q; } queues[QUEUES]; static union { NVNqueueBuilder game; queue_builder_t b; } qb[2];
static dev_t_ device; static pool_t pools[POOLS]; static uint32_t words[POOLS][2][WORDS];
static uint64_t made[4];
static uint64_t pool_of(const void *p) { return p ? (uint64_t)((const pool_t *)p - pools) : 99; }
static void syncs(void) {
    int i = (int)below(SYNCS); sync_t *o = &game->sync[i].s; NVNsync *s = &game->sync[i].game; const NVNsync *none = (const NVNsync *)(uintptr_t)(below(2) ? 0 : below(0x10000));
    static const uint64_t timeouts[] = {0, 0, 1, 1000000, 16666667, 5000000000ull, UINT64_MAX, UINT64_MAX};
    NVNqueue *q = &queues[below(QUEUES)].game; uint64_t timeout = timeouts[below(8)]; if (below(400) == 0) s = (NVNsync *)none; else asked = o;
    switch (below(20)) {
        case 0: if (asked) num(CALL(SyncInitialize, s, (NVNdevice *)&device)); made[0]++; break;   // over a live one too
        case 1: if (asked) CALL(SyncFinalize, s); made[1]++; break;
        case 2: { int32_t status = 5; if (asked) num(NEWER(SyncInitializeFromFencedGLSync, NVNboolean, (NVNsync *, NVNdevice *, const void *, int32_t *), s, NULL, below(9) ? (void *)(uintptr_t)(1 + below(99)) : NULL, below(4) ? &status : NULL)); num((uint64_t)status); break; }
        case 3: { uint64_t gl = 5; if (asked) num((uint64_t)NEWER(SyncCreateGLSync, int32_t, (const NVNsync *, uint64_t *), s, below(9) ? &gl : NULL)); num(gl); break; }
        case 4: CALL(SyncSetDebugLabel, s, "a sync"); break;
        case 5: case 6: case 7: case 8: last += below(3); CALL(QueueFenceSync, q, s, (NVNsyncCondition)below(4), (int)below(2)); break;
        case 9: if (asked) { o->fenced = 2; o->fence = last ? last - below(last < 4 ? last : 4) : 0; } break;   // a window's acquire (nvn_present.c)
        case 10: if (asked) { o->fence = ++last; o->fenced = 1; } break;   // a submission with a fence command (vka_worker.c)
        case 11: case 12: num(CALL(QueueWaitSync, q, s)); break;
        case 13: num((uint64_t)(int64_t)nvn_host_signal_sync(below(9) && asked ? (void *)s : NULL)); break;
        default: {   // asked with no timeout for a sync never fenced, today's answer is 2 (not yet), the old C's was 0
            int poll = asked && !timeout && !o->fenced; uint64_t is = (uint64_t)CALL(SyncWait, s, timeout);
#ifdef NEW
            if (poll && is != 2) die("a poll of a sync never fenced");
            if (poll) is = 0;
#endif
            (void)poll; num(is); break; }
    }
    if (gone && mprotect(game, sizeof *game, PROT_READ | PROT_WRITE)) die("mprotect");
    gone = 0; asked = NULL; num(o->magic); num(o->fenced); num(o->fence);
}
static void event(void) {
    ev_t *o = &events[below(EVENTS)].e; NVNevent *e = (NVNevent *)o; int n = (int)below(2); NVNeventBuilder *b = &eb[n].game; int p = (int)below(POOLS);
    switch (below(12)) {
        case 0: CALL(EventBuilderSetDefaults, b); break;
        case 1: case 2: CALL(EventBuilderSetStorage, b, below(20) ? (NVNmemoryPool *)&pools[p] : NULL, (int64_t)below(WORDS) * 4); break;
        case 3: num(pool_of(NEWER(EventBuilderGetMemoryPool, void *, (const NVNeventBuilder *), b))); num((uint64_t)NEWER(EventBuilderGetMemoryOffset, int64_t, (const NVNeventBuilder *), b)); break;
        case 4: case 5: num(CALL(EventInitialize, e, b)); break;
        case 6: CALL(EventFinalize, e); break;
        case 7: if (o->val) num(CALL(EventGetValue, e)); break;
        case 8: num(pool_of(NEWER(EventGetMemoryPool, void *, (const NVNevent *), e))); num((uint64_t)NEWER(EventGetMemoryOffset, int64_t, (const NVNevent *), e)); break;
        case 9: pools[p].mem = below(5) ? (uint8_t *)words[p][below(2)] : NULL; made[2]++; break;   // the pool finalized, and another made in its place: an event keeps the word it had
        default: if (o->val) CALL(EventSignal, e, (NVNeventSignalMode)below(3), (uint32_t)below(1ull << 32)); break;
    }
    num(o->magic); num(o->val ? (uint64_t)((uint8_t *)o->val - (uint8_t *)words) : 9); num(o->val ? *o->val : 9); num(pool_of(o->pool)); num((uint64_t)o->off); num((uint64_t)eb[n].b.off);
}
static void queue(void) {
    int i = (int)below(QUEUES), n = (int)below(2); NVNqueue *q = &queues[i].game; queue_t *o = &queues[i].q; NVNqueueBuilder *b = &qb[n].game; queue_builder_t *w = &qb[n].b; size_t size = below(3) ? below(1 << 20) : below(UINT64_MAX);
    switch (below(17)) {
        case 0: CALL(QueueBuilderSetDevice, b, (NVNdevice *)(below(5) ? &device : NULL)); break;
        case 1: CALL(QueueBuilderSetDefaults, b); break;
        case 2: CALL(QueueBuilderSetFlags, b, (int)below(1ull << 32)); break;
        case 3: CALL(QueueBuilderSetCommandMemorySize, b, size); break;
        case 4: CALL(QueueBuilderSetComputeMemorySize, b, size); break;
        case 5: CALL(QueueBuilderSetControlMemorySize, b, size); break;
        case 6: CALL(QueueBuilderSetCommandFlushThreshold, b, size); break;
        case 7: num(CALL(QueueBuilderGetQueueMemorySize, b)); break;
        case 8: CALL(QueueBuilderSetQueueMemory, b, (void *)(uintptr_t)size, size / 2); break;
        case 9: NEWER(QueueBuilderSetQueuePriority, void, (NVNqueueBuilder *, int), b, 1); NEWER(QueueBuilderSetPrimaryQueue, void, (NVNqueueBuilder *, NVNqueue *), b, q); break;
        case 10: case 11: device.origin = (uint32_t)below(2); num(CALL(QueueInitialize, q, b)); made[3]++; break;
        case 12: CALL(QueueFinalize, q); break;
        case 13: { uint8_t info[8] = {1, 2, 3, 4, 5, 6, 7, 8}; num((uint64_t)CALL(QueueGetError, q, below(3) ? (NVNqueueErrorInfo *)info : NULL)); for (int k = 0; k < 8; k++) num(info[k]); break; }
        case 14: CALL(QueueFlush, q); NEWER(QueueResetMemoryUsageCounts, void, (NVNqueue *), q); break;
        default: if (below(20) == 0) CALL(QueueFinish, q); break;
    }
    num(o->magic); num((uint64_t)(uintptr_t)o->dev == (uintptr_t)&device); num(o->submits); num((uint64_t)o->origin_ll); num(o->serial);
    num(w->flags); num(w->cmd_sz); num(w->comp_sz); num(w->ctl_sz); num(w->flush); num((uint64_t)(uintptr_t)w->mem); num(w->mem_sz); num((uintptr_t)w->dev == (uintptr_t)&device);
}
int main(int argc, char **argv) {
    if (argc < 2) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull;
    game = mmap((void *)0x210000000000ull, sizeof *game, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0); if (game == MAP_FAILED) die("mmap");
    for (int i = 0; i < POOLS; i++) pools[i].mem = (uint8_t *)words[i][0];
    for (int i = 1; i <= STEPS; i++) {
        uint64_t before = atomic_load(&g_sync_ns), waited = blocked + polls; if (below(8) == 0) gpu();
        switch (below(8)) { case 0: event(); break; case 1: queue(); break; default: syncs(); break; }
        if (atomic_load(&g_sync_ns) != before && blocked + polls == waited) die("time without a wait");
        if (i % (STEPS / 10) == 0) printf("%d %016llx\n", i, (unsigned long long)sum);
    }
    for (int i = 0; i < 5; i++) printf("%llu ", (unsigned long long)atomic_load(&nvn_sync_wait_n[i]));
    printf("answers, %llu low pointers, %llu polls, %llu blocked, %llu endless ones given up, GL handles %llu made %llu freed, %llu inits %llu finalized, %llu pools, %llu queues\n", (unsigned long long)atomic_load(&nvn_sync_low_n),
           (unsigned long long)polls, (unsigned long long)blocked, (unsigned long long)given_up, (unsigned long long)handed, (unsigned long long)freed, (unsigned long long)made[0], (unsigned long long)made[1], (unsigned long long)made[2], (unsigned long long)made[3]);
    return atomic_load(&g_sync_ns) == 0;
}
