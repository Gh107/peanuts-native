// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// vka_queue_idle of vka_dev.c (cut out by tests/test_fence_ring.py) while the replay goes on submitting. Submissions that come in between its wait and the queue's lock are held at gates,
// which a CPU wait for the last fence or the event of a submission after them opens: vkQueueWaitIdle under the lock would never return.
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <vulkan/vulkan_core.h>

#define VRED(...) (printf("[RED] " __VA_ARGS__), puts(""))
static struct { VkDevice dev; VkQueue q; VkSemaphore tl; uint64_t tl_queued; pthread_mutex_t qmu; } V = {.qmu = PTHREAD_MUTEX_INITIALIZER};
static uint64_t reserved, gpu, now, blocked;   // the last fence reserved, what the GPU has done, the clock, the fence a CPU thread waits for
static int coming, gates, stuck, idles;        // gated submissions still to come in, closed gates, whether they stay closed, vkQueueWaitIdle calls
static VkResult answer, idle_answer;
static int losses;
static void vka_device_lost(const char *what) {
    assert(!pthread_mutex_trylock(&V.qmu));
    pthread_mutex_unlock(&V.qmu);
    losses++;
}
static uint64_t now_ns(void) { return now; }
static uint64_t vka_fence_queued(void) { return V.tl_queued; }
static uint64_t vka_fence_last(void) { return reserved; }
static uint64_t vka_hang_ns(void) { return 1000000000; }
static int hung;   // 2: found while the gates are drained
static int vka_hung(void) { return hung == 1; }
static int vka_worker_cpu_wait(uint64_t f) { gpu = blocked = f; return 1; }
static void vka_worker_cpu_wait_end(int w) {   // (a part of a submission: nothing on the timeline tells of it)
    assert(w), blocked = 0;
    if (coming) coming--, gates++, reserved++;
}
static int vka_gate_pending(void) { return gates; }
static int vka_gate_drain_until(uint64_t deadline) {
    assert(!pthread_mutex_trylock(&V.qmu) && !pthread_mutex_unlock(&V.qmu));
    if (deadline > now) now = deadline;
    if (hung) hung = 1, gates = 0;
    if (blocked == reserved && !stuck) gates = 0;
    return gates;
}
static VkResult wait_semaphores(VkDevice d, const VkSemaphoreWaitInfo *i, uint64_t ns) { (void)d, (void)ns; assert(gpu >= *i->pValues); return answer; }
static VkResult wait_idle(VkQueue q) {
    (void)q, idles++;
    assert(pthread_mutex_trylock(&V.qmu));
    if (gates || hung) puts("the queue waits at a gate while its lock is held"), exit(1);
    return idle_answer;
}
static struct { PFN_vkWaitSemaphores vkWaitSemaphores; PFN_vkQueueWaitIdle vkQueueWaitIdle; } vk = {wait_semaphores, wait_idle};
static int gate_cw_enter(uint64_t f) { (void)f; return -1; }
static void gate_cw_leave(int s) { (void)s; }
static uint64_t vka_done(void) { return gpu; }
static void pn_vkb_slow_wait_note(const char *s, uint64_t w, uint64_t want, uint64_t q, uint64_t d, uint64_t l, int g) { (void)s; (void)w; (void)want; (void)q; (void)d; (void)l; (void)g; }
#include "idle.inc"
int main(void) {
    V.tl_queued = reserved = 3;
    assert(vka_queue_idle() == 1 && idles == 1);
    coming = 12;
    assert(vka_queue_idle() == 1 && idles == 2 && !coming && !gates);
    coming = stuck = 1;
    assert(vka_queue_idle() == 0 && idles == 2 && now >= vka_hang_ns());
    gates = 0, coming = 1, hung = 2;
    assert(vka_queue_idle() == 0 && idles == 2);
    hung = gates = 0, answer = VK_TIMEOUT;
    assert(vka_queue_idle() == 0 && idles == 2 && !pthread_mutex_trylock(&V.qmu));
    pthread_mutex_unlock(&V.qmu);
    assert(!losses);
    answer = VK_ERROR_DEVICE_LOST;
    assert(!vka_queue_idle() && losses == 1 && idles == 2);
    answer = VK_SUCCESS;
    idle_answer = VK_ERROR_DEVICE_LOST;
    assert(!vka_queue_idle() && losses == 2 && idles == 3);
    idle_answer = VK_ERROR_OUT_OF_HOST_MEMORY;
    assert(!vka_queue_idle() && losses == 2 && idles == 4);
    puts("the queue is idle, and its lock was never held over a gate");
    return 0;
}
