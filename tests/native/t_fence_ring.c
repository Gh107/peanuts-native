// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The fences of vka_dev.c with its completion thread (cut out by tests/test_fence_ring.py), beside a GPU that lags behind. One submission in four has no GPU work to wait for: its
// command buffer could not be ended, or the queue refused it, and vka_fence_cpu ends its fence. Some have no signal of their own, as while a queue is parked: the next one's signal
// and record stand for them too. The effects of every fence have to run, once and in order, and a fence is only published after its own. t_fence_ring SEED
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <vulkan/vulkan_core.h>

#define VRED(...) (printf("[RED] " __VA_ARGS__), puts(""))
#define DEV_LIVE(field, otherwise) (otherwise)
#define PN_SCHED(call, otherwise) (otherwise)
enum { VKA_WD_GUEST_WAIT };
static struct { VkDevice dev; VkSemaphore tl; uint64_t tl_queued; } V;
static VkSemaphore g_cuts;
static _Atomic uint64_t gpu;   // the timeline: what the GPU has done
static VkResult wait_semaphores(VkDevice d, const VkSemaphoreWaitInfo *i, uint64_t ns) { (void)d, (void)i, (void)ns; return VK_TIMEOUT; }
static VkResult counter(VkDevice d, VkSemaphore s, uint64_t *v) { (void)d, (void)s; *v = atomic_load(&gpu); return VK_SUCCESS; }
static struct { PFN_vkWaitSemaphores vkWaitSemaphores; PFN_vkGetSemaphoreCounterValue vkGetSemaphoreCounterValue; } vk = {wait_semaphores, counter};
static uint64_t now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec; }
static VkResult vka_tl_wait(VkSemaphore s, uint64_t want, uint64_t ns) {
    (void)s;
    for (uint64_t end = now_ns() + ns; atomic_load(&gpu) < want; usleep(20)) if (now_ns() >= end) return VK_TIMEOUT;
    return VK_SUCCESS;
}
static int vka_hung(void) { return 0; }
static uint64_t vka_hang_ns(void) { return 6000000000; }
static void hang_declare(uint64_t want, uint64_t at, double s, const char *why) { printf("a hang at fence %llu (%llu, %.1f s, %s)\n", (unsigned long long)want, (unsigned long long)at, s, why); fflush(stdout); _exit(3); }
static void vka_exec_stall_parts(void) {}
static uint64_t vka_post_release(void *ops, int n) { (void)ops, (void)n; return 0; }
static int vka_worker_cpu_wait(uint64_t f) { (void)f; return 0; }
static void vka_worker_cpu_wait_end(int w) { (void)w; }
static uint64_t vka_wd_enter(int what) { (void)what; return 0; }
static void vka_wd_leave(uint64_t w) { (void)w; }
static void vka_fp_host(const char *name) { (void)name; }
void vka_perf_thread(int nice) { (void)nice; }
static uint64_t pn_vkb_tail_pool_reader(void) { return 0; }
static void pn_vkb_tail_settled(uint64_t ns) { (void)ns; }
static int vka_gate_pending(void) { return 0; }
static void pn_vkb_slow_wait_note(const char *s, uint64_t w, uint64_t want, uint64_t q, uint64_t d, uint64_t l, int g) { (void)s; (void)w; (void)want; (void)q; (void)d; (void)l; (void)g; }
static const char *pn_env_get(const char *k) { (void)k; return NULL; }
static int gate_cw_enter(uint64_t f) { (void)f; return -1; }
static void gate_cw_leave(int s) { (void)s; }
#include "vka_compwake.h"
#include "fences.inc"

enum { SUBMISSIONS = 6000 };   // (more than the ring has places)
static _Atomic uint64_t ran;   // the last fence whose effects ran
static _Atomic uint64_t first[SUBMISSIONS + 1];   // the first fence a record's effects are for; they are for all from there to its own
static void effects(void *ops, int n) {
    uint64_t fence = (uint64_t)n, from = atomic_load(&first[fence]), before = atomic_load(&ran);
    if (before != from - 1) { printf("the effects of fence %llu run after those of %llu\n", (unsigned long long)fence, (unsigned long long)before); fflush(stdout); _exit(1); }
    if (vka_done() >= from) { printf("fence %llu was published before its effects ran\n", (unsigned long long)from); fflush(stdout); _exit(1); }
    atomic_store(&ran, fence);
    free(ops);
}
static void *gpu_main(void *arg) {   // does what is on the queue, in steps, late
    unsigned seed = *(unsigned *)arg;
    for (;;) {
        uint64_t queued = vka_fence_queued(), at = atomic_load(&gpu);
        if (at < queued) atomic_store(&gpu, at + 1 + (uint64_t)rand_r(&seed) % (queued - at));
        if (rand_r(&seed) % 3) usleep((unsigned)rand_r(&seed) % 60);
    }
    return NULL;
}
int main(int argc, char **argv) {
    unsigned seed = argc > 1 ? (unsigned)atoi(argv[1]) : 1, other = seed + 1000, ended = 0, silent = 0;
    alarm(60);   // (a fence whose effects never run leaves its place in the ring taken, and a later one waits for it)
    pthread_t t;
    assert(!pthread_create(&t, NULL, gpu_main, &other) && !pthread_create(&t, NULL, completion_main, NULL));
    for (uint64_t f = 0; f < SUBMISSIONS;) {
        uint64_t from = f + 1;
        for (f = vka_fence_next(); f < SUBMISSIONS && rand_r(&seed) % 4 == 0; f = vka_fence_next()) silent++;
        atomic_store(&first[f], from);
        if (rand_r(&seed) % 4) {   // the queue took it
            __atomic_store_n(&V.tl_queued, f, __ATOMIC_RELEASE);
            vka_fence_post(f, malloc(1), (int)f, effects, 0);
        } else {
            ended += vka_done() < vka_fence_queued();
            vka_fence_cpu(f, malloc(1), (int)f, effects);
            if (vka_done() < f) return printf("fence %llu is not done after vka_fence_cpu\n", (unsigned long long)f), 1;
        }
        if (!(rand_r(&seed) % 50)) usleep((unsigned)rand_r(&seed) % 300);
    }
    if (!vka_wait_done(SUBMISSIONS, 20000000000) || atomic_load(&ran) != SUBMISSIONS) return printf("the effects ran up to %llu\n", (unsigned long long)atomic_load(&ran)), 1;
    printf("%d fences, %u ends by the CPU with older ones still open, %u without a signal: all effects once and in order\n", SUBMISSIONS, ended, silent);
    return !ended || !silent;
}
