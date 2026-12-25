// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// A game that ends and makes memory pools all the time, as Unreal Engine games do (tests/test_pool_churn.py puts vka_mem.c and the driver of crates/rt-vk-backend/tests/c_memory
// before this). Sizes and numbers are those of a DRAGON QUEST XI S log (Adreno 735, Turnip): pools of 0.25 to 12 MiB, 4.5 MiB on average, some 50 at a time in 0.3 GiB, half of
// their pages not zero, a driver that takes 1.7 ms a MiB to allocate, and a GPU that is two frames behind. The heap gives the first range that fits, so a new pool often lies where the last one ended.
//   pool_churn FRAMES how [alloc [ms]]   how: 1 the give-back thread, 0 without (DM_VK_GIVEBACK_ASYNC=0), 2 nor does anything linger (core-0.1.6); as 1, but
// 3 vkFreeMemory takes the range down (Adreno), 4 exported memory, 5 AHardwareBuffers (both
// with DM_VK_GIVEBACK_ASYNC=1), 6 and 7 AHardwareBuffers and placed
// maps where the HAL has it off, 8 AHardwareBuffers with small pools, which share blocks; alloc: every n-th allocation fails, 0 none; ms: more
// time between the frames
enum { LIVE = 50, STEP = 64 << 10, HEAP = (700 << 20) / STEP };
static const uint32_t SIZES[] = {4, 4, 4, 4, 8, 4, 12, 8, 1, 2};   // MiB (and a quarter for the ninth)
static struct { uint32_t at, n, stamp; } live_pool[LIVE];
static uint8_t used[HEAP];   // 64 KiB steps of the heap a live pool has
static uint32_t stamp_of[HEAP], stamps;   // the last pool there: what its pages hold
static int small;   // pools of 64 to 256 KiB
static _Thread_local int ending;   // the game's thread ends a pool
static _Atomic int game_waits;
static uint64_t handed_over[1 << 16];   // when each submission went to the GPU
static uint64_t in_ends, in_asks, longest_end;

static uint64_t real_ns(void) { struct timespec t; syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec; }
static void rest(uint64_t ns) { struct timespec t = {0, (long)ns}; nanosleep(&t, NULL); }
static void gpu_is_behind(uint64_t fence) {   // done with a submission 30 ms after it has it
    uint64_t now = real_ns(), done = handed_over[fence] + 30000000;
    if (now < done) game_waits += ending, rest(done - now);
}

static uint64_t gpu_reached(void) {
    uint64_t f = __atomic_load_n(&fence_last, __ATOMIC_ACQUIRE);
    while (f > 1 && real_ns() < handed_over[f] + 30000000) f--;
    return f;
}

// Every other page holds the number of its pool and its own, the rest is zero
static uint64_t word(uint32_t stamp, uint32_t step, uint32_t page) { return page & 1 ? 0 : (uint64_t)stamp << 32 | step << 8 | page; }
static uint64_t *page_at(uint32_t step, uint32_t page) { return (uint64_t *)(GUEST + (size_t)step * STEP + page * PAGE + 24); }
static void fill_pool(uint32_t at, uint32_t n, uint32_t stamp) {
    for (uint32_t s = at; s < at + n; s++) for (uint32_t p = 0; p < 16; p++) if (*page_at(s, p) != word(stamp, s, p)) *page_at(s, p) = word(stamp, s, p);
    for (uint32_t s = at; s < at + n; s++) stamp_of[s] = stamp;
}
static void cpu_reads(uint32_t at, uint32_t n, const char *when) {
    for (uint32_t s = at; s < at + n; s++) if (stamp_of[s]) for (uint32_t p = 0; p < 16; p++) {
        uint64_t got = *(volatile uint64_t *)page_at(s, p);
        if (got != word(stamp_of[s], s, p)) wrong("%s: the CPU reads %#llx at step %u page %u, where the game wrote %#llx", when, (unsigned long long)got, s, p, (unsigned long long)word(stamp_of[s], s, p));
    }
}
static int gpu_reads(uint32_t at, uint32_t n) {   // 0: not placed
    for (uint32_t s = at; s < at + n; s++) for (uint32_t p = 0; p < 16; p += 5) {
        VkBuffer b; VkDeviceSize o; uint64_t got = 0, want = word(stamp_of[s], s, p);
        if (!vka_addr(U(page_at(s, p)), 8, &b, &o, NULL)) return 0;
        if (pread(buffer_of(b)->bound->fd, &got, 8, (off_t)(buffer_of(b)->at + o)) != 8 || got != want) wrong("the GPU reads %#llx at step %u page %u, where the game wrote %#llx", (unsigned long long)got, s, p, (unsigned long long)want);
    }
    return 1;
}

static void end_pool(int i) {
    uint32_t at = live_pool[i].at, n = live_pool[i].n;
    uint8_t *mem = GUEST + (size_t)at * STEP; size_t size = (size_t)n * STEP;
    nvn_dirty_remove_range(mem, size);
    uint64_t t0 = real_ns();
    ending = 1, gpb_pool_del(mem, size), ending = 0;
    uint64_t t = real_ns() - t0;
    in_ends += t; if (t > longest_end) longest_end = t;
    cpu_reads(at, n, "right after the pool has ended");
    if (!below(3)) fill_pool(at, n, ++stamps);   // the game's own data now, while its segment may still be there or go this moment
    memset(used + at, 0, n);
    live_pool[i].n = 0;
    for (int k = 0; small && k < LIVE; k++) if (live_pool[k].n && stamp_of[live_pool[k].at]) {   // its neighbours in the block have what they had
        cpu_reads(live_pool[k].at, live_pool[k].n, "in a neighbour of a pool that has ended");
        gpu_reads(live_pool[k].at, live_pool[k].n);
    }
}
static int missing;   // asks that found no memory
static void make_pool(int i) {
    uint32_t k = (uint32_t)below(sizeof SIZES / sizeof *SIZES), n = small ? 1 + k % 4 : k == 8 ? 4 : SIZES[k] * 16, at = 0, run = 0;
    for (; at < HEAP && run < n; at++) run = used[at] ? 0 : run + 1;
    if (run < n) return;
    at -= n;
    memset(used + at, 1, n);
    int before = (int)below(3);   // the game fills the memory before it makes the pool, before the GPU is given it, or after
    uint8_t *mem = GUEST + (size_t)at * STEP; size_t size = (size_t)n * STEP;
    cpu_reads(at, n, "before a pool is made there");
    if (before == 0) fill_pool(at, n, ++stamps);
    gpb_pool_add(mem, size), nvn_dirty_add_range(mem, size);
    if (before == 1) fill_pool(at, n, ++stamps);
    uint64_t t0 = real_ns();
    gpb_pool_need(mem, size, "a buffer");
    in_asks += real_ns() - t0;
    if (before == 2) fill_pool(at, n, ++stamps);
    if (stamp_of[at]) { cpu_reads(at, n, "in a pool"); if (!gpu_reads(at, n)) missing++; }
    live_pool[i].at = at, live_pool[i].n = n;
}
int main(int argc, char **argv) {
    int frames = atoi(argv[1]), how = atoi(argv[2]), ends = 0;
    setvbuf(stdout, NULL, _IOLBF, 0);
    seed = 0x9E3779B97F4A7C15, real_time = 1, gpu_waits = gpu_is_behind, gpu_done = gpu_reached;
    if (syscall(SYS_mmap, GUEST, GUEST_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | MAP_FIXED_NOREPLACE, -1, 0) != (long)GUEST) return 3;
    struct sigaction sa = {.sa_sigaction = on_signal, .sa_flags = SA_SIGINFO | SA_NODEFER};
    sigaction(SIGSEGV, &sa, NULL), sigaction(SIGBUS, &sa, NULL);
    cfg = pn_engine_config_default(), live = calloc(1, sizeof *live);
    atomic_store(&live->maps_cache, true), atomic_store(&live->coalesce_pct, 40);
    cfg.mem.giveback_async = how == 1 || how == 3 || how == 6 || how == 7 ? -1 : how > 3, defaults.pool_giveback_thread = how < 6;
    if (how == 2) pn_hal_os_trim(10);
    driver();
    atomic_store(&g_maps_n, 1000), atomic_store(&g_maps_max, 65530);   // (as after the first look of vk-maps, which does not run here)
    takes_down = how == 3;
    if (how > 3 && how != 7) V.placed = V.placed_range = V.unmap_reserve = 0, V.fd_alias = 1, V.fd_ahb = how >= 5, V.q = (VkQueue)0x54, V.qf = 2;
    small = names_again = how == 8;
    log_begin();
    handed_over[fence_last] = real_ns();
    for (int i = 0; i < LIVE; i++) make_pool(i);
    in_ends = in_asks = 0, page_ns = 6600;
    if (argc > 3) fail_alloc = atoi(argv[3]);
    uint64_t start = real_ns();
    for (int f = 0; f < frames; f++) {
        for (int k = below(4) ? 1 : 1 + (int)below(6); k--;) { int i = (int)below(LIVE); if (live_pool[i].n) end_pool(i), ends++; }
        for (int i = 0; i < LIVE; i++) if (!live_pool[i].n && below(2)) make_pool(i);
        handed_over[fence_last + 1] = real_ns(), __atomic_store_n(&fence_last, fence_last + 1, __ATOMIC_RELEASE);
        rest(16000000);
        for (uint64_t ms = argc > 4 ? strtoull(argv[4], NULL, 10) : 0; ms; ms--) rest(1000000);
    }
    double seconds = (double)(real_ns() - start) / 1e9;
    fail_alloc = 0, gpu_waits = NULL, gpu_done = NULL;
    for (int i = 0; i < 1100; i++) pools_late();   // (what found no memory is placed at a later submission)
    for (int i = 0; i < LIVE; i++) if (live_pool[i].n && stamp_of[live_pool[i].at] && !gpu_reads(live_pool[i].at, live_pool[i].n)) wrong("a pool is not placed at the end");
    uint64_t peak; vka_mem_placed_bytes(&peak);
    uint64_t hits = 0; pn_mem_linger_stats(&hits, NULL, NULL, NULL);
    for (int i = 0; i < LIVE; i++) if (live_pool[i].n) end_pool(i);
    linger_sweep(1);
    if (how != 2 && how) { const PnVkbSegDevice d = seg_dev(); pn_vkb_seg_spares_age(&d, true); }
    for (int i = 0; i < 2000 && atomic_load(&live_memories); i++) rest(1000000);
    cpu_reads(0, HEAP, "when all is given back");
    if (atomic_load(&live_memories) || atomic_load(&live_buffers) || hardware_buffers) wrong("%d memories and %d buffers are left", atomic_load(&live_memories), atomic_load(&live_buffers));
    for (int fd = 3; fd < 64; fd++) { char name[64], path[32]; ssize_t n; snprintf(path, sizeof path, "/proc/self/fd/%d", fd); if ((n = readlink(path, name, 63)) > 0 && (name[n] = 0, strstr(name, "memfd:memory") || strstr(name, "memfd:ahb"))) wrong("a file of the memory is still open"); }
    if (getenv("LOG")) { char *l = NULL; size_t n = 0; FILE *f = fdopen(dup(log_fd), "r"); rewind(f); while (getline(&l, &n, f) > 0) fputs(l, stdout); }
    if (getenv("LOG")) printf("asks: allocation %.0f ms, protections read %.0f, copy %.0f, maps %.0f, prefault %.0f, protections back %.0f\n", (double)g_ph[0] / 1e6, (double)g_ph[1] / 1e6, (double)g_ph[2] / 1e6, (double)g_ph[3] / 1e6, (double)g_ph[4] / 1e6, (double)g_ph[5] / 1e6);
    printf("%d ends in %.1f s: %.1f ms in them on the game's thread, the longest %.1f, %d waits for the GPU; %.1f ms in the asks; %llu taken back; %d without memory; peak %.0f MiB; %d allocations; %s\n", ends, seconds,
           (double)in_ends / 1e6, (double)longest_end / 1e6, atomic_load(&game_waits), (double)in_asks / 1e6, (unsigned long long)hits, missing, (double)peak / 1048576, nmemories, g_gb_ok ? "with the thread" : "without the thread");
    return 0;
}
