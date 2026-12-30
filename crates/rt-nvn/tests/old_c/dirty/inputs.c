// The game and the replay: pools that come and go and share pages, uploads that protect, writes through the fault handler, writes of the host. The arguments: a seed,
// how many steps, how many pools at most, the memory in pages, how often in 1,000 steps a protection may fail, the switches (NAME=value;..., - for none)
// The old C ends a pool by the range of its memory, today's by the pool: with a new pool over the memory of a live one they differ, so no two live pools share a byte here
// (the crates' unit tests have that case). Before a host's write and in a hold no release fails here: the old C left such a page protected, today's releases all around it
#define ARENA 0x200000000000ull
enum { PAGE = 4096, MOST = 6000, STAMPS = 64 };
static uint64_t unclaimed;
static void on_segv(int sig, siginfo_t *si, void *uc) {
    (void)sig; void *p = si->si_addr; int saved = errno;
    if (!fault_hook || (uintptr_t)p < ARENA || (uintptr_t)p >= ARENA + (1ull << 32)) { signal(SIGSEGV, SIG_DFL); return; }
    // (a release that fails here, or at a pool's end, could make the old C claim a fault it did not end, forever: rt-memory's own tests have that)
    int failing = fail; fail = 0; errno = 77; int ours = fault_hook(p, 1, uc); fail = failing; num((uint64_t)ours); num((uint64_t)errno); errno = saved;
    if (!ours) { unclaimed++; if (unclaimed < 40) explain_hook(p); syscall(SYS_mprotect, (uintptr_t)p & ~(uintptr_t)(PAGE - 1), PAGE, PROT_READ | PROT_WRITE); }
}
int main(int argc, char **argv) {
    if (argc < 7) return 1;
    random_state = (uint64_t)atoi(argv[1]) * 0x9e3779b97f4a7c15ull; int steps = atoi(argv[2]); unsigned most = (unsigned)atoi(argv[3]); uint64_t pages = (uint64_t)atoi(argv[4]), fails = (uint64_t)atoi(argv[5]);
    switches = strcmp(argv[6], "-") ? argv[6] : NULL;
#ifdef NEW
    tell_switches();
#endif
    uint8_t *arena = mmap((void *)ARENA, pages * PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0); if (arena != (void *)ARENA) return 1;
    struct sigaction sa = {.sa_sigaction = on_segv, .sa_flags = SA_SIGINFO}; sigaction(SIGSEGV, &sa, NULL);
    static struct { uint8_t *at; size_t n; } pool[MOST]; unsigned live = 0; static struct { const void *span; uint8_t *at; size_t n; uint64_t stamp; } tex[STAMPS]; memset(tex, 0, sizeof tex);
    uint64_t seen[4] = {0};
    for (int step = 1; step <= steps; step++) {
        unsigned what = (unsigned)below(100), t = (unsigned)below(STAMPS); skip = (int)below(2); fail = below(1000) < fails ? 1 + (int)below(2) : 0;
        if ((what < 6 && live < most) || !live) {
            if (live < most) {   // a pool beside another one half of the time, and not always at a page's start
                unsigned beside = live ? (unsigned)below(live) : 0;
                uint8_t *at = live && below(2) ? pool[beside].at + pool[beside].n : arena + below(pages * 2) * (PAGE / 2); size_t n = (1 + below(below(3) ? 40 : 400)) * (PAGE / 2);
                if (at + n > arena + pages * PAGE) continue;
                unsigned i = 0; while (i < live && (at >= pool[i].at + pool[i].n || pool[i].at >= at + n)) i++;
                if (i < live) continue;
                pool[live].at = at; pool[live++].n = n; nvn_dirty_add_range(at, n);
            }
        } else if (what < 10 && live) { unsigned i = (unsigned)below(live); fail = 0; END(pool[i].at, pool[i].n); pool[i] = pool[--live]; }
        else if (what < 40) {   // an upload: stamp, protect, read
            unsigned i = (unsigned)below(live); size_t off = below(pool[i].n), n = 1 + below(pool[i].n - off); uint8_t *at = pool[i].at + off; if (below(20) == 0) n += 3 * PAGE;
            tex[t].span = nvn_dirty_span(at, n); tex[t].at = at; tex[t].n = n; tex[t].stamp = nvn_dirty_now(); num(tex[t].span != NULL); num(tex[t].stamp);
            // Replay the old single-pool upload contract. It never protected a span
            // crossing pools. dirty/tests.rs checks protection and writes across joins.
            size_t protect = below(100) ? n : 0;
            if (!protect || tex[t].span) nvn_dirty_protect(at, protect);
        } else if (what < 60) { for (unsigned k = (unsigned)below(6); k > 0; k--) { unsigned i = (unsigned)below(live); uint8_t *at = pool[i].at + below(pool[i].n); *(volatile uint8_t *)at = (uint8_t)step; } }
        else if (what < 70) { unsigned i = (unsigned)below(live); size_t off = below(pool[i].n), n = below(pool[i].n - off + 1) + (below(8) ? 0 : 5 * PAGE); fail = 0; if (prepare) prepare(pool[i].at + off, n); }
        else if (what < 92 && tex[t].at) {
            size_t off = below(tex[t].n), n = below(tex[t].n - off + 1), lo = 5, hi = 5; uint64_t stamp = tex[t].stamp - (below(10) ? 0 : below(tex[t].stamp + 1));
            // Recheck coverage since the pool may have been replaced since upload.
            int whole = !nvn_dirty_span(tex[t].at, tex[t].n) || nvn_dirty_since(tex[t].at, tex[t].n, stamp);
            int part = (n && !nvn_dirty_span(tex[t].at + off, n)) || nvn_dirty_since_span(tex[t].span, tex[t].at + off, n, stamp);
            int b = nvn_dirty_bounds_since(tex[t].span, tex[t].at + off, n, stamp, &lo, &hi);
            num((uint64_t)whole); num((uint64_t)part); num((uint64_t)b); num(lo); num(hi); seen[whole != 0]++; seen[2 + (part != 0)]++;
        } else if (what < 94) { uint8_t *at = arena + below(pages) * PAGE; fail = 0; nvn_dirty_hold(at, below(60) * PAGE); num(nvn_dirty_now()); nvn_dirty_unhold(); }
        else if (what < 97 && tex[t].at) nvn_dirty_unprotect_unused(tex[t].at, tex[t].n);
        else if (what == 97 && below(40) == 0) nvn_dirty_release_all();
        else if (what == 98 && below(steps / 100) == 0) num(nvn_dirty_block_at_least((size_t)1 << (10 + below(9))));
        else if (what == 99 && below(20) == 0 && tex[t].at) { char text[700];   // (glibc writes a null pointer longer than Android: only whole texts have one)
            nvn_dirty_debug(tex[t].span, tex[t].at, tex[t].n, tex[t].stamp, text, below(4) || !tex[t].span || !nvn_dirty_span(tex[t].at, tex[t].n) ? sizeof text : below(300)); LOG("%s", text); if (explain_hook && below(4) == 0) explain_hook(tex[t].at); }
        fail = 0; num(nvn_dirty_now()); num(nvn_dirty_block_bytes());
        uint64_t a, b, c; int e; nvn_dirty_stats(&a, &b); num(a); num(b); nvn_dirty_mp_stats(&a, &b, &c); num(a); num(b); nvn_dirty_mp_fail(&a, &e); num(a); num((uint64_t)e);
        if (step % 20000 == 0) printf("%d %016llx\n", step, (unsigned long long)sum);
    }
    printf("clean %llu, written %llu; parts: clean %llu, written %llu; %llu mprotect calls, %llu faults not claimed\nsum %016llx\n", (unsigned long long)seen[0], (unsigned long long)seen[1], (unsigned long long)seen[2],
           (unsigned long long)seen[3], (unsigned long long)calls, (unsigned long long)unclaimed, (unsigned long long)sum);
    return 0;
}
