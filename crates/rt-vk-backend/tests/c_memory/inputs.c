// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Random worlds for vka_mem.c (generate.py). A game's thread makes and ends pools, writes and gives memory back, the replay thread asks for addresses, joins and looks up.
// After every step the guest's bytes are what the game wrote, its pages can be read, and what the GPU has at an address is what the CPU reads there.

enum { PAGES = 768 << 8, POOLS = 40 };   // the first 768 MiB / 4 KiB; only a few of them are ever written
static uint8_t open_page[PAGES];   // the guest may use it
static struct { uint32_t page; uint64_t at, value; } written[512]; static int nwritten;   // some of what the game wrote: one word each
static struct { uintptr_t mem; uint64_t size; } pool[POOLS]; static int npools;

// ---------- Two threads that take turns ----------
static pthread_mutex_t turn_mu = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t turn_cv = PTHREAD_COND_INITIALIZER;
static void (*job)(void); static int job_done;
static void *game_thread(void *arg) {
    (void)arg;
    for (;;) {
        pthread_mutex_lock(&turn_mu);
        while (!job) pthread_cond_wait(&turn_cv, &turn_mu);
        void (*run)(void) = job;
        pthread_mutex_unlock(&turn_mu);
        run();
        pthread_mutex_lock(&turn_mu);
        job = NULL, job_done = 1;
        pthread_cond_broadcast(&turn_cv);
        pthread_mutex_unlock(&turn_mu);
    }
    return NULL;
}
static void on_game_thread(void (*run)(void)) {
    pthread_mutex_lock(&turn_mu);
    job = run, job_done = 0;
    pthread_cond_broadcast(&turn_cv);
    while (!job_done) pthread_cond_wait(&turn_cv, &turn_mu);
    pthread_mutex_unlock(&turn_mu);
}

// ---------- What the game does ----------
static uint32_t area(void) { return (uint32_t)below(3) ? (uint32_t)below(2048) : (uint32_t)below(PAGES - 40000); }
static void store(uint32_t page) {
    if (!open_page[page]) return;
    uint64_t *at = (uint64_t *)(GUEST + (size_t)page * PAGE + (1 + below(511)) * 8), value = next() | 1;   // (the first word is the thread's beside)
    *at = value;
    int i = 0;
    while (i < nwritten && written[i].at != U(at)) i++;
    if (i == 512) i = (int)below(512);
    if (i == nwritten) nwritten++;
    written[i].page = page, written[i].at = U(at), written[i].value = value;
}
static void game_writes(void) { for (int i = 0; i < 6; i++) { uint32_t p = npools && below(4) ? (uint32_t)((pool[below((uint64_t)npools)].mem - U(GUEST)) / PAGE + below(16)) : area(); store(p); } }
static void game_makes_pool(void) {
    if (npools == POOLS) return;
    uint32_t pages = below(24) ? 1 + (uint32_t)below(below(2) ? 8 : 300) : 8200 + (uint32_t)below(3000), at = area();   // (a large one is placed by parts)
    for (int tries = 0; tries < 20; tries++, at = area()) {
        int ok = at + pages < PAGES;
        for (int i = 0; ok && i < npools; i++) ok = pool[i].mem >= U(GUEST) + (uint64_t)(at + pages) * PAGE || pool[i].mem + pool[i].size <= U(GUEST) + (uint64_t)at * PAGE || (pages < 300 && !below(4));   // pools may lie over each other
        for (uint32_t p = at; ok && p < at + pages; p++) ok = open_page[p];
        if (!ok) continue;
        uint64_t mem = U(GUEST) + (uint64_t)at * PAGE + (below(6) ? 0 : 256 * below(8)), size = (uint64_t)pages * PAGE - (below(6) ? 0 : 512);
        pool[npools].mem = mem, pool[npools++].size = size;
        EVENT("add", mem, size);
        gpb_pool_add((void *)mem, size);
        nvn_dirty_add_range((void *)mem, size);
        return;
    }
}
static void game_ends_pool(void) {
    if (!npools) return;
    int i = (int)below((uint64_t)npools);
    uintptr_t mem = pool[i].mem; uint64_t size = pool[i].size;
    pool[i] = pool[--npools];
    EVENT("del", mem, size);
    nvn_dirty_remove_range((void *)mem, size);
    gpb_pool_del((void *)mem, size);
}
static uint32_t intruder_page;
static void game_gives_back(void) {   // the host maps inaccessible pages over what the game gives back, once the hook has run
    uint32_t at = area(), n = 1 + (uint32_t)below(40);
    if (intruder_at && intruder_page >= at && intruder_page < at + n) return;
    uintptr_t lo = U(GUEST) + (uintptr_t)at * PAGE, hi = lo + (uintptr_t)n * PAGE;
    EVENT("give back", lo, hi);
    dm_gfx_guest_release(lo, hi);
    if (syscall(SYS_mmap, lo, hi - lo, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED, -1, 0) == -1) wrong("give back: %s", strerror(errno));
    prot_mark(lo, hi - lo);
    memset(open_page + at, 0, n);
    for (int i = 0; i < nwritten;) if (written[i].page >= at && written[i].page < at + n) written[i] = written[--nwritten]; else i++;
}
static void game_maps_again(void) {
    uint32_t at = area();
    for (uint32_t p = at; p < at + 2048 && p < PAGES; p++) if (!open_page[p]) {
        uint32_t n = 0;
        while (p + n < PAGES && !open_page[p + n]) n++;
        uint8_t *lo = GUEST + (size_t)p * PAGE;
        EVENT("map again", U(lo), n);
        dm_gfx_guest_open(lo, (size_t)n * PAGE);
        mprotect(lo, (size_t)n * PAGE, PROT_READ | PROT_WRITE);
        memset(open_page + p, 1, n);
        return;
    }
}

// ---------- What the replay does ----------
static uintptr_t some(uint64_t *len) {
    if (!npools || !below(12)) { *len = 1 + below(70000); return U(GUEST) + (uintptr_t)area() * PAGE; }
    int i = (int)below((uint64_t)npools);
    uint64_t in = below(3) ? 0 : below(pool[i].size);
    *len = below(3) ? 1 + below(pool[i].size - in) : pool[i].size - in;
    return pool[i].mem + in;
}
static void look_up(void) {
    uint64_t len;
    uintptr_t at = some(&len);
    VkBuffer b = NULL; VkDeviceSize o = 0; VkDeviceAddress a = 0;
    int whole = vka_addr(at, len, &b, &o, &a);
    EVENT("look up", at, len, whole, U(b), o, a);
    b = NULL, o = 0;
    uint64_t run = vka_addr_run(at, len, &b, &o);
    EVENT("run", run, U(b), o);
    for (int i = 0; i < 2; i++) {   // the second time the replay thread may have kept the answer
        b = NULL, o = 0;
        run = vka_gpu_addr_run(at, len, &b, &o);
        EVENT("resolved run", run, U(b), o);
    }
}
static void ask(void) { uint64_t len; uintptr_t at = some(&len); EVENT("need", at, len); if (below(3)) gpb_pool_need((void *)at, len, "a buffer"); else gpb_pool_place((void *)at, len, "a texture"); }
static void track(void) {   // the pages of a texture are write-protected
    uint64_t len;
    uintptr_t at = some(&len);
    if (len > 1 << 20) len = 1 << 20;
    nvn_dirty_protect((void *)at, len);
}
static void sweep(void) { linger_sweep((int)below(2)); }

// ---------- What has to hold ----------
static int beside;   // the give-back thread runs, in its own time: no sums, but all of this holds
static void check_all(int step);
static void check(int step) {
    if (!beside) { check_all(step); return; }
    pthread_mutex_lock(&g_pl);   // (it takes no segment out of the table now; what it has begun ends first)
    while (pend_wait_as(0, UINTPTR_MAX, "before a check")) {}
    check_all(step);
    pthread_mutex_unlock(&g_pl);
}
static void check_all(int step) {
    for (int i = 0; i < nwritten; i++) {
        uint64_t value = *(volatile uint64_t *)written[i].at;
        if (value != written[i].value) wrong("step %d: the CPU reads %#llx at %#llx, where the game wrote %#llx", step, (unsigned long long)value, (unsigned long long)written[i].at, (unsigned long long)written[i].value);
        VkBuffer b; VkDeviceSize o;
        if (shadow_on || !vka_addr(written[i].at, 8, &b, &o, NULL)) continue;
        buffer *g = buffer_of(b);
        if (!g->bound || pread(g->bound->fd, &value, 8, (off_t)(g->at + o)) != 8 || value != written[i].value) wrong("step %d: the GPU reads %#llx at %#llx, where the game wrote %#llx", step, (unsigned long long)value, (unsigned long long)written[i].at, (unsigned long long)written[i].value);
    }
    if (intruder_at) {
        for (int i = 0; i < 1000000 && atomic_load(&intruder_wrote) != atomic_load(&intruder_asked); i++) sched_yield();
        if (atomic_load(intruder_at) != atomic_load(&intruder_asked)) wrong("step %d: the %llu. write of a thread beside is lost: %llu", step, (unsigned long long)atomic_load(&intruder_asked), (unsigned long long)atomic_load(intruder_at));
    }
    for (int i = 0; i < 6; i++) {   // what the guest has can be read
        uint32_t p = area();
        sigjmp_buf back;
        volatile int reads = 0;
        if (!sigsetjmp(back, 1)) { may_fault = &back; (void)*(volatile uint8_t *)(GUEST + (size_t)p * PAGE); reads = 1; }
        may_fault = NULL;
        if (open_page[p] && !reads) wrong("step %d: page %#x cannot be read", step, p);
        EVENT("page", p, reads);   // (what the game gave back may be readable again: where a range has more runs of protections than one look takes, they are not kept)
    }
}
static void world(uint64_t number, int steps) {
    seed = number * 0x9E3779B97F4A7C15 | 1;
    for (int i = 0; i < 8; i++) next();
    setvbuf(stdout, NULL, _IOLBF, 0);
    log_begin();
    if (syscall(SYS_mmap, GUEST, GUEST_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED_NOREPLACE, -1, 0) != (long)GUEST) wrong("no guest memory: %s", strerror(errno));
    memset(open_page, 1, sizeof open_page);
    struct sigaction sa = {.sa_sigaction = on_signal, .sa_flags = SA_SIGINFO | SA_NODEFER};
    sigaction(SIGSEGV, &sa, NULL), sigaction(SIGBUS, &sa, NULL);
    cfg = pn_engine_config_default(), live = calloc(1, sizeof *live);
    atomic_store(&live->maps_cache, below(4) != 0), atomic_store(&live->coalesce_pct, below(3) ? 40 : 0), atomic_store(&live->vmirror, 0), atomic_store(&live->unplace_remap, !below(12));   // (maps_mode 0: no thread of its own)
    ram_mb = (long[]){4096, 8192, 16384}[below(3)];
    cfg.mem.place_part_mb = below(2) ? 1024 : 32, cfg.mem.release_part = below(8) != 0, cfg.mem.defer_free = !below(6), cfg.mem.giveback_async = beside, cfg.mem.pool_blocks = beside;
    driver();
    takes_down = below(3) != 0, shadow_on = !below(10), V.bda = below(6) != 0, V.unmap_reserve = below(6) != 0, V.placed_range = below(6) != 0;
    if (below(5) == 0) V.max_alloc = 1 << 20;
    if (below(3) == 0) fail_alloc = 6 + (int)below(20);
    if (below(5) == 0) fail_buffer = 20;
    if (below(5) == 0) odd_types = 20;
    if (below(5) == 0) wants_more = 9;
    if (below(6) == 0) fail_map = 25;
    if (number > 120 && number <= 150) {   // a driver without placed maps: the host maps the memory's file over the guest's pages
        cfg.mem.place_part_mb = 32, V.placed = V.placed_range = V.unmap_reserve = 0, V.fd_alias = 1, V.fd_ahb = below(2) != 0, V.q = (VkQueue)0x54, V.qf = 2;
        if (!below(4)) fail_submit = 2;
        forgets = !below(4);
        char why[160];
        int works = vka_fd_probe(&vk, V.pd, V.dev, &V.memp, V.bda, V.fd_ahb, why, sizeof why);
        event(why, 1, (uint64_t)works);
        EVENT("the GPU sees it", (int64_t)vka_fd_alias_gpu_ok());
    }
    if (number > 150) fail_place = 5;
    pthread_t t;
    if (pthread_create(&t, NULL, game_thread, NULL)) wrong("no thread");
    vka_mem_rec_thread();
    sparse_maps = number % 3 == 0;   // (else no virtual pool was ever mapped)
    if (below(2)) {   // its page is one the game keeps, where pools come and go
        intruder_page = (uint32_t)below(2048), intruder_at = (_Atomic uint64_t *)(GUEST + (size_t)intruder_page * PAGE);
        if (pthread_create(&t, NULL, intruder, NULL)) wrong("no thread");
    }
    static void (*const GAME[])(void) = {game_makes_pool, game_makes_pool, game_makes_pool, game_ends_pool, game_ends_pool, game_writes, game_writes, game_gives_back, game_maps_again, ask, look_up, sweep};
    static void (*const REPLAY[])(void) = {ask, ask, ask, look_up, look_up, track, track, vka_mem_join_due};
    for (int step = 0; step < steps; step++) {
        if (loud) printf("step %d\n", step);
        if (!below(4)) atomic_fetch_add(&clock_ns, below(3000000000));
        if (!below(6)) fence_last++;
        if (below(5) < 3) on_game_thread(GAME[below(sizeof GAME / sizeof *GAME)]);
        else REPLAY[below(sizeof REPLAY / sizeof *REPLAY)]();
        log_lines();
        EVENT("views", atomic_load(&vka_seg_gen));
        if (loud && getenv("WATCH")) {   // a page of the guest: how it is mapped, whenever that changes
            static char was[256];
            char now[256] = "nowhere", l[256];
            uint64_t at = U(GUEST) + strtoull(getenv("WATCH"), NULL, 0) * PAGE, lo, hi;
            FILE *f = fopen("/proc/self/maps", "r");
            while (fgets(l, sizeof l, f)) if (sscanf(l, "%lx-%lx", &lo, &hi) == 2 && lo <= at && at < hi) strcpy(now, l);
            fclose(f);
            if (strcmp(was, now)) printf("  WATCH open %d: %s", open_page[strtoull(getenv("WATCH"), NULL, 0)], strcpy(was, now));
        }
        check(step);
        if (step % 16 == 0) {
            static uint64_t lo[4096], hi[4096], bda[4096];
            int n = vka_mem_chunks(lo, hi, bda, 4096);
            for (int i = 0; i < n; i++) EVENT("chunk", lo[i], hi[i], bda[i]);
            char text[400];
            vka_mem_describe(U(GUEST) + (uint64_t)area() * PAGE, text, sizeof text);
            uint64_t peak, now = vka_mem_placed_bytes(&peak);
            event(text, 2, now, peak);
        }
    }
    while (npools) on_game_thread(game_ends_pool);
    if (beside) { printf("%llu holds\n", (unsigned long long)number); fflush(stdout); return; }
    for (int i = 0; i < 40; i++) atomic_fetch_add(&clock_ns, 10000000000), on_game_thread(sweep);
    log_lines(), check(steps);
    EVENT("left", live_memories, live_buffers + hardware_buffers, vka_mem_placed_bytes(NULL));
    printf("%llu %016llx %llu\n", (unsigned long long)number, (unsigned long long)sum, (unsigned long long)events);
    fflush(stdout);
}
int main(int argc, char **argv) {   // FIRST LAST STEPS, or one world loudly: N STEPS; BESIDE=1: with the give-back thread
    beside = getenv("BESIDE") != NULL;
    if (argc == 3) { loud = 1; world(strtoull(argv[1], NULL, 10), atoi(argv[2])); _exit(0); }
    int bad = 0;
    for (uint64_t i = strtoull(argv[1], NULL, 10); i <= strtoull(argv[2], NULL, 10); i++) {
        fflush(stdout);
        pid_t child = fork();
        if (!child) { alarm(60); world(i, atoi(argv[3])); _exit(0); }
        int status;
        waitpid(child, &status, 0);
        if (status) { printf("%llu stopped: %#x\n", (unsigned long long)i, status); bad = 1; }
    }
    return bad;
}
