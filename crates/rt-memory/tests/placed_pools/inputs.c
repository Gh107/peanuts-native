// Kirby and the Forgotten Land's pools: many small ones at any 4 KiB page, made, asked for and finalized all the time by two threads, while the replay thread asks too, the
// host sweeps the segments that linger and takes memory back. After every turn of any thread: an address a live pool was asked for is placed, and stays so when all
// that lingers has gone. An ask may be put off: the replay thread's, as nothing it waits for may wait for the GPU, and any when there is no memory. Then it is
// placed later without another ask of the game's. The arguments: a seed, the turns of each thread, and what to leave out or add (1: the replay thread asks while it records;
// 2: it does not ask; 4: nothing is given back to the system; 8: there is no memory now and then)
enum { PAGES = 128, POOLS = 64, ASKS = 6 };
#define SPACE 0x40a0800000ull
typedef struct { uintptr_t mem; uint64_t size; int live, dying, ending, busy, nasks; struct { uintptr_t a, e; const char *by; int put_off, rounds; } asked[ASKS]; } game_pool;
static game_pool pools[POOLS];
static int joining; static uint64_t steps, turns, looked, counts[9]; static int seed, while_recording, no_replay_asks, no_releases, no_memory, never_memory;
static _Noreturn void die(const char *fmt, ...) {
    va_list ap; va_start(ap, fmt); printf("seed %d, turn %llu, %s: ", seed, (unsigned long long)turns, threads[self].name); vprintf(fmt, ap); va_end(ap); putchar('\n'); fflush(stdout); _exit(1);
}
// ---------- What happened, for a failure ----------
enum { EVENTS = 4000 };
static char events[EVENTS][200]; static int nevents;
static void event(const char *fmt, ...) {
    char *to = events[nevents++ % EVENTS]; int n = snprintf(to, 200, "%6llu %-12s ", (unsigned long long)turns, threads[self].name);
    va_list ap; va_start(ap, fmt); vsnprintf(to + n, (size_t)(200 - n), fmt, ap); va_end(ap);
}
static void event_segments(void) {   // the segments that came to another count of references, or went, since the last look
    static seg_t was[PAGES]; static int nwas;
    for (int i = 0; i < nwas; i++) {
        int k = sg_find(was[i].lo), there = k >= 0 && g_sg[k].lo == was[i].lo && g_sg[k].hi == was[i].hi;
        if (there && g_sg[k].refs == was[i].refs) continue;
        event("(segment %#lx-%#lx: %d references, now %d%s)", (unsigned long)was[i].lo, (unsigned long)was[i].hi, was[i].refs, there ? g_sg[k].refs : -1, there && g_nhole && pn_mem_holes_over(g_hole, was[i].lo, was[i].hi) ? ", with a hole" : "");
    }
    nwas = g_nsg; memcpy(was, g_sg, (size_t)g_nsg * sizeof *was);
}
static _Noreturn void lost(const game_pool *p, uintptr_t a, uintptr_t e, const char *by) {
    for (int i = nevents > EVENTS ? nevents - EVENTS : 0; i < nevents; i++) {
        unsigned long lo, hi; const char *at = strstr(events[i % EVENTS], "0x");
        if (at && sscanf(at, "%lx-%lx", &lo, &hi) == 2 && lo < p->mem + p->size && p->mem < hi) puts(events[i % EVENTS]);
    }
    die("%#lx-%#lx of the live pool %#lx+%#llx, asked for by the %s thread, is not placed", (unsigned long)a, (unsigned long)e, (unsigned long)p->mem, (unsigned long long)p->size, by);
}
// ---------- The driver ----------
static int place(uintptr_t lo, uintptr_t hi, VkDeviceSize *grow, int can_retry) {
    (void)grow; if (can_retry && below(60) == 0) return -1;   // no memory: what lingers goes, then once more
    if (never_memory) return 0;
    if (no_memory && !t_round) for (int i = 0; i < g_npool; i++) if (g_pool[i].waits && llabs((char *)g_pool[i].held - (char *)&hi) < 65536 /* on this stack: this thread places it */) die("a pool that found no memory is tried outside a round");
    if (no_memory && below(30) == 0) { event("no memory for %#lx-%#lx", (unsigned long)lo, (unsigned long)hi); return 0; }
    int k = sg_find(hi - 1); if (k >= 0 && g_sg[k].hi > lo) die("%#lx-%#lx is placed twice", (unsigned long)lo, (unsigned long)hi);
    if (pending_over(lo, hi)) die("%#lx-%#lx is placed while it is given back", (unsigned long)lo, (unsigned long)hi);
    static uint64_t id; seg_t s = {lo, hi, .mem = ++id, .buf = id, .refs = 1};
    turn();
    pthread_rwlock_wrlock(&g_rw); sg_insert(&s); g_placed_bytes += hi - lo; t_place_bytes += hi - lo; pthread_rwlock_unlock(&g_rw);
    event("placed %#lx-%#lx", (unsigned long)lo, (unsigned long)hi); counts[0]++; return 1;
}
static void unplace(const seg_t *s) {   // waits for the GPU: for the submission that is being recorded, too
    (void)s; if (recording == self) die("the replay thread waits for the submission it records");
    if (recording >= 0) wait_for(FOR_GPU, NULL, submission);
    uint32_t was[256]; memcpy(was, gone, sizeof was);   // the protections are read here, the bytes after the turn: no page may go in between (SIGSEGV)
    event("gave back %#lx-%#lx", (unsigned long)s->lo, (unsigned long)s->hi); turn(); counts[1]++;
    for (uintptr_t a = s->lo; a < s->hi; a += 4096) if (*gone_at(a) != was[gone_at(a) - gone]) die("page %#lx went back to the system while a give-back reads it", (unsigned long)a);
}
static int compact(uintptr_t lo, uintptr_t hi) { holes_cut(lo, hi); return 1; }
// ---------- What must hold ----------
static int placed(uintptr_t a, uintptr_t e) {
    while (a < e) { int k = sg_find(a); if (k < 0 || g_sg[k].hi <= a) return 0; a = g_sg[k].hi; }
    return 1;
}
static void check(void) {
    turns++; event_segments();
    if (joining) return;
    for (int i = 0; i < POOLS; i++) if (pools[i].live) for (int j = 0; j < pools[i].nasks; j++) {
        uintptr_t a = pools[i].asked[j].a, e = pools[i].asked[j].e; looked++;
        if (placed(a, e)) pools[i].asked[j].put_off = 0;
        else if (!pools[i].asked[j].put_off) lost(&pools[i], a, e, pools[i].asked[j].by);
    }
}
static struct { uintptr_t lo, hi; } returned[THREADS];   // the memory each thread is giving back to the system
static int taken(uintptr_t lo, uintptr_t hi, int but_ending) {
    for (int i = 0; i < THREADS; i++) if (returned[i].lo < hi && lo < returned[i].hi) return 1;
    for (int i = 0; i < POOLS; i++) if ((pools[i].live || (pools[i].dying && !(but_ending && pools[i].ending))) && pools[i].mem < hi && lo < pools[i].mem + pools[i].size) return 1;
    return 0;
}
// ---------- The game ----------
static void ask(game_pool *p, const char *by) {
    uint64_t n = p->size >> 12, first = below(n), len = below(3) ? 1 + below(n - first) : n - first; if (below(4) == 0) { first = 0; len = n; }
    uintptr_t a = p->mem + first * 4096, e = a + len * 4096; if (below(2)) { a += 16 * below(200); e -= 16 * below(50); }
    p->busy++; 
    if (below(3)) gpb_pool_need((void *)a, e - a, "a buffer"); else gpb_pool_place((void *)a, e - a, "a texture");
    p->busy--; event("asked for %#lx-%#lx", (unsigned long)a, (unsigned long)e);
    int put_off = !placed(a, e) && (!strcmp(by, "replay") || no_memory); if (put_off) { event("(put off)"); counts[8]++; }
    int j = p->nasks < ASKS ? p->nasks++ : (int)below(ASKS); p->asked[j].a = a; p->asked[j].e = e; p->asked[j].by = by; p->asked[j].put_off = put_off; p->asked[j].rounds = 0; counts[2]++;
}
static game_pool *any(int unused) {
    int from = (int)below(POOLS);
    for (int i = 0; i < POOLS; i++) { game_pool *p = &pools[(from + i) % POOLS]; if (p->live && !(unused && p->busy)) return p; }
    return NULL;
}
static void make(void) {
    game_pool *p = NULL; for (int i = 0; i < POOLS && !p; i++) if (!pools[i].live && !pools[i].dying) p = &pools[i];
    uint64_t n = below(8) ? 1 + below(16) : 1 + below(48), at = below(PAGES - n);
    if (!p || (taken(SPACE + at * 4096, SPACE + (at + n) * 4096, 0) && (below(8) || returned[1].hi || returned[2].hi))) return;   // (now and then over one that is still there, or goes just now)
    for (int i = 0; i < POOLS; i++) if ((pools[i].live || pools[i].dying) && pools[i].mem == SPACE + at * 4096) return;
    *p = (game_pool){.mem = SPACE + at * 4096, .size = n * 4096, .dying = 1};
    event("makes %#lx-%#lx", (unsigned long)p->mem, (unsigned long)(p->mem + p->size)); gpb_pool_add((void *)p->mem, p->size); p->dying = 0; p->live = 1; counts[3]++;
    if (below(3)) ask(p, "game's");
}
static void finalize(void) {
    game_pool *p = any(1); if (!p) return;
    p->live = 0; p->dying = p->ending = 1; event("ends %#lx-%#lx", (unsigned long)p->mem, (unsigned long)(p->mem + p->size)); POOL_DEL((void *)p->mem, p->size); p->dying = p->ending = 0; event("ended %#lx-%#lx", (unsigned long)p->mem, (unsigned long)(p->mem + p->size)); counts[4]++;
}
static void *game_thread(void *arg) {
    (void)arg;
    for (uint64_t i = 0; i < steps; i++) {
        int live = 0; for (int k = 0; k < POOLS; k++) live += pools[k].live;
        uint64_t what = below(no_releases ? 19 : 21);
        if (what < 7 || live < 3) make();
        else if (what < 12 || live > 20) finalize();
        else if (what < 19) { game_pool *p = any(0); if (p) ask(p, "game's"); }
        else {   // the game's allocator gives pages back to the system that no pool is over, or one that another thread ends right now (Xenoblade Chronicles X)
            uint64_t n = 1 + below(12); uintptr_t lo = SPACE + below(PAGES - n) * 4096;
            for (int k = 0; k < POOLS; k++) if (pools[k].ending && below(2)) { lo = pools[k].mem; n = pools[k].size >> 12; break; }
            if (!taken(lo, lo + n * 4096, 1)) { event("releases %#lx-%#lx", (unsigned long)lo, (unsigned long)(lo + n * 4096)); returned[self].lo = lo; returned[self].hi = lo + n * 4096; if (!vka_mem_release(lo, lo + n * 4096)) { turn(); pages_go(lo, lo + n * 4096); } returned[self].hi = 0; counts[5]++; }
        }
        turn();
    }
    return NULL;
}
static void join_some(void) {   // two segments end to end become one, while nothing is recorded
    pthread_mutex_lock(&g_pl); int k = g_nsg > 1 ? (int)below((uint64_t)g_nsg - 1) : -1;
    if (k >= 0 && g_sg[k].hi == g_sg[k + 1].lo && g_sg[k].refs > 0 && g_sg[k + 1].refs > 0) {
        joining = 1; seg_t *old = malloc(2 * sizeof *old), s = {g_sg[k].lo, g_sg[k + 1].hi, .mem = 1ull << 40 | turns, .buf = 1, .refs = 1}; memcpy(old, &g_sg[k], 2 * sizeof *old);
        pthread_rwlock_wrlock(&g_rw); atomic_fetch_add(&g_sg_gen, 1); gs_out(old[0].lo, old[1].hi, 2); memmove(&g_sg[k], &g_sg[k + 2], (size_t)(g_nsg - k - 2) * sizeof *g_sg); g_nsg -= 2;
        if (g_nhole) { pn_mem_holes_cut(g_hole, s.lo, s.hi); g_nhole = (int)pn_mem_holes_len(g_hole); }
        pthread_rwlock_unlock(&g_rw); event("joins %#lx-%#lx", (unsigned long)s.lo, (unsigned long)s.hi); join_finish(&s, old, 2); joining = 0; counts[6]++;
    }
    pthread_mutex_unlock(&g_pl);
}
// What was put off is asked again at every submission's start: the second time that nobody gives memory back, it is placed
static void put_off_ends(void) {
    for (int i = 0; i < POOLS && !no_memory; i++) if (pools[i].live) for (int j = 0; j < pools[i].nasks; j++) {
        if (!pools[i].asked[j].put_off || placed(pools[i].asked[j].a, pools[i].asked[j].e) || pending_over(0, UINT64_MAX)) pools[i].asked[j].rounds = 0;
        else if (++pools[i].asked[j].rounds > 1) lost(&pools[i], pools[i].asked[j].a, pools[i].asked[j].e, pools[i].asked[j].by);
    }
}
static void *replay_thread(void *arg) {
    (void)arg; vka_mem_rec_thread();
    for (uint64_t i = 0; i < steps; i++) {
        if (below(3) == 0) join_some();
        submission++; if (while_recording) recording = self;
        pools_late(); put_off_ends();
        for (uint64_t n = no_replay_asks ? 0 : below(5); n--;) { game_pool *p = any(0); if (p) ask(p, "replay"); turn(); }
        recording = -1; turn();
    }
    return NULL;
}
static void *maps_thread(void *arg) {
    (void)arg;
    for (uint64_t i = 0; i < steps; i++) {
        clock_ns += below(3000000000ull); int urgent = below(12) == 0;
        event("sweeps%s", urgent ? " all" : ""); linger_sweep(urgent); event("swept"); counts[7]++; for (int k = 0; k < 6; k++) turn();
    }
    return NULL;
}
// A pool whose head another pool's memory covers, and no memory for the rest: the rounds go on for all of it, though a buffer that is known lies at its start
static void a_head_that_is_placed(void) {
    uint64_t size = 4ull << 20; threads[0].name = "replay"; vka_mem_rec_thread(); part_pages = 1ull << 20;
    gpb_pool_add((void *)SPACE, 0x10000); gpb_pool_need((void *)SPACE, 0x10000, "a buffer");
    gpb_pool_add((void *)SPACE, size); pn_mem_bounds_insert(1, SPACE, 0x8000, SPACE, 1);
    for (int fails = 0; fails < 5; fails++) {
        never_memory = 1; if (!fails) gpb_pool_need((void *)(SPACE + 0x20000), 0x1000, "a buffer"); for (int i = 0; i < 3 << fails; i++) pools_late();
        if (placed(SPACE, SPACE + size)) die("there was no memory");
    }
    never_memory = 0; for (int i = 0; i < 1100; i++) pools_late();
    if (!placed(SPACE, SPACE + size)) die("the rounds have given the pool up");
    for (int i = 0; i < g_npool; i++) if (g_pool[i].lazy || g_pool[i].waits) die("a pool still waits");
    puts("a head that is placed: ok"); fflush(stdout); _exit(0);
}
int main(int argc, char **argv) {
    if (argc == 2) { sem_init(&threads[0].go, 0, 0); nthreads = 1; random_state = 1; a_head_that_is_placed(); }
    if (argc < 3) return 1;
    seed = atoi(argv[1]); steps = (uint64_t)atoi(argv[2]); int how = argc > 3 ? atoi(argv[3]) : 0; while_recording = how & 1; no_replay_asks = how & 2; no_releases = how & 4; no_memory = how & 8; random_state = (uint64_t)seed * 0x9e3779b97f4a7c15ull;
    align_to = seed % 3 == 2 ? 0x10000 : 4096; tier = (uint32_t)seed % 3;
    threads[0].name = "main"; sem_init(&threads[0].go, 0, 0); nthreads = 1;
    spawn("game", game_thread, NULL); spawn("second game", game_thread, NULL); spawn("replay", replay_thread, NULL); spawn("maps", maps_thread, NULL);
    wait_for(FOR_ALL, NULL, 0);
    no_memory = 0; for (int i = 0; i < 1100; i++) pools_late();
    for (int i = 0; i < POOLS; i++) for (int j = 0; j < pools[i].nasks; j++) pools[i].asked[j].put_off = 0;
    clock_ns += 100000000000ull; linger_sweep(0); linger_sweep(1); check();
    for (int i = 0; i < POOLS; i++) if (pools[i].live) { pools[i].live = 0; POOL_DEL((void *)pools[i].mem, pools[i].size); }
    linger_sweep(1); wait_for(FOR_ALL, NULL, 0);
    if (g_nsg) die("%d segments are left with no pool, the first %#lx-%#lx with %d references", g_nsg, (unsigned long)g_sg[0].lo, (unsigned long)g_sg[0].hi, g_sg[0].refs);
    printf("%llu turns, %llu looks; %llu placed, %llu given back, %llu asks, %llu pools, %llu finalized, %llu releases, %llu joins, %llu sweeps, %llu put off\n", (unsigned long long)turns, (unsigned long long)looked, (unsigned long long)counts[0],
           (unsigned long long)counts[1], (unsigned long long)counts[2], (unsigned long long)counts[3], (unsigned long long)counts[4], (unsigned long long)counts[5], (unsigned long long)counts[6], (unsigned long long)counts[7], (unsigned long long)counts[8]);
    fflush(stdout); _exit(0);
}
