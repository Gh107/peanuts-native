// PEANUTS: model of the deferred uniform buffer descriptor path (vka_draw.c ubo_desc): shadow memo hits and misses, with the miss costed like vka_tex_gw_read
// (a mutex, a scan of the submission's pending writes, a copy of the bound range). Not run by `make run`: cc -O2 -I.. bench_android_ubdefer.c -lpthread
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include "../../gfx/vk_android/vka_ub_defer.h"

enum { NGW = 250, SHARED = 3, DRAWS = 800 };
static struct { uint64_t lo, hi; } gw[NGW];
static uint8_t mem[1 << 20], shadow[1 << 16];
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static volatile uint64_t sink;
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e9 + t.tv_nsec; }
static void gw_read_model(uint64_t addr, uint64_t n) {   // the shape of vka_tex_gw_read: copy, lock, scan
    memcpy(shadow, mem + (addr & 0xfffff) % (sizeof mem - 65536), (size_t)n);
    pthread_mutex_lock(&mu);
    uint64_t hits = 0;
    for (int i = 0; i < NGW; i++) if (!(gw[i].hi <= addr || gw[i].lo >= addr + n)) hits++;
    pthread_mutex_unlock(&mu); sink += hits;
}
static double run(int new_memo, uint64_t size, long *misses) {
    static vka_ub_q q; vka_ub_reset(&q); memset(&q, 0, sizeof q);
    uint8_t d[256]; memset(d, 1, sizeof d);
    uint64_t base = 0x10000000, perdraw = base, shared0 = base + 0x100000;
    struct { int valid; uint64_t seq, a; } old = {0, 0, 0}; uint64_t oldseq = 0;
    for (int i = 0; i < NGW; i++) { gw[i].lo = base + (uint64_t)i * 4096; gw[i].hi = gw[i].lo + 256; }
    long miss = 0; double t0 = now();
    for (int r = 0; r < 20; r++) {
        vka_ub_reset(&q); old.valid = 0;
        for (int i = 0; i < DRAWS; i++) {
            d[0] = (uint8_t)(i + r);
            int ch; if (vka_ub_defer(&q, perdraw + (uint64_t)(i % 64) * 4096, 256, d, &ch) && ch) oldseq++;       // the game's per-draw update
            if (i % 8 == 0) { d[1]++; if (vka_ub_defer(&q, shared0 + 8192, 256, d, &ch) && ch) oldseq++; }       // a shared block updated now and then
            uint64_t u[1 + SHARED] = {perdraw + (uint64_t)(i % 64) * 4096, shared0, shared0 + 4096, shared0 + 8192};
            for (int k = 0; k < 1 + SHARED; k++) {
                if (!vka_ub_overlaps(&q, u[k], size)) continue;
                if (new_memo) { if (vka_ub_memo_find(&q, u[k], size, 0) >= 0) continue; gw_read_model(u[k], size); vka_ub_memo_put(&q, u[k], size, 0); miss++; }
                else { if (old.valid && old.seq == oldseq && old.a == u[k]) continue; gw_read_model(u[k], size); old.valid = 1; old.seq = oldseq; old.a = u[k]; miss++; }
            }
        }
    }
    *misses = miss; return (now() - t0) / (20.0 * DRAWS);
}
int main(void) {
    for (uint64_t size = 256; size <= 16384; size *= 8) {
        long m0, m1; double a = run(0, size, &m0), b = run(1, size, &m1);
        printf("bound size %5llu: old %7.0f ns a draw (%.2f shadows a draw), memo %7.0f ns a draw (%.2f shadows a draw)\n", (unsigned long long)size, a, m0 / (20.0 * DRAWS), b, m1 / (20.0 * DRAWS));
    }
    return 0;
}
