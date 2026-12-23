"""A commit whose vkQueueSubmit fails (vka_exec.c sub_commit) still owes its timeline value: later submissions and the game's SyncWaits wait for it.

The host used to signal it at once, past GPU work queued before it that was still running (an early SyncWait, scratch and staging reused while the GPU read them,
VUID-VkSemaphoreSignalInfo-value-03259). Now an empty batch signals it through the queue; only if that fails too does the host signal it, once the queue is idle.
The failure branch is taken from vka_exec.c and built with stand-ins that record the calls."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
EXEC = REPO / 'engine/gfx/vk_android/vka_exec.c'
CFLAGS = ['-std=gnu11', '-O1', '-Wall', '-Wextra', '-Werror', '-Wno-unused-function', '-Wno-unused-variable', '-Wno-unused-parameter',
          '-fsanitize=address,undefined', '-fno-sanitize-recover=all', '-pthread']


def build_and_run(test: unittest.TestCase, code: str) -> None:
    cc = shutil.which('cc')
    if not cc:
        test.skipTest('needs a C compiler')
    with tempfile.TemporaryDirectory() as tmp:
        src, exe = Path(tmp) / 't.c', Path(tmp) / 't'
        src.write_text(code)
        build = subprocess.run([cc, *CFLAGS, str(src), '-o', str(exe)], capture_output=True, text=True)
        test.assertEqual(build.returncode, 0, build.stderr)
        run = subprocess.run([str(exe)], capture_output=True, text=True)
        test.assertEqual(run.returncode, 0, run.stdout + run.stderr)


FAIL_PRELUDE = r'''
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <string.h>
#define VRED(...) ((void)0)
#define VRED_ONCE(...) ((void)0)
typedef int VkResult; typedef void *VkSemaphore, *VkCommandBuffer;
#define VK_SUCCESS 0
#define VK_ERROR_DEVICE_LOST (-4)
#define VK_NULL_HANDLE NULL
enum { QT_SUBMIT_ERR = 1 };
typedef struct { int kind; } pop;
static struct { pthread_mutex_t qmu; VkSemaphore tl; uint64_t tl_queued; } V = {PTHREAD_MUTEX_INITIALIZER, (VkSemaphore)1, 0};
static struct { uint64_t serial; } S;
static VkCommandBuffer g_cb;
static int g_hung, g_submit_r;
static char g_log[64]; static uint64_t g_val;   // the calls, in order: s(ubmit) i(dle) h(ost signal) c(pu effects) p(ost after the fence)
static void note(char c) { size_t k = strlen(g_log); g_log[k] = c; g_log[k + 1] = 0; }
static int vka_hung(void) { return g_hung; }
static void vka_qtrace(int a, uint64_t b, uint64_t c, uint64_t d, uint32_t e, uint64_t f, uint64_t g, uint64_t h, void *p) {}
static VkResult vka_submit(VkCommandBuffer cb, uint64_t signal, uint32_t nwait, const VkSemaphore *w, const uint64_t *wv, const void *st, VkSemaphore bin) {
    assert(!cb && !nwait && !bin); note('s'); g_val = signal; if (!g_submit_r && signal > V.tl_queued) V.tl_queued = signal; return g_submit_r; }
static int vka_queue_idle(void) { assert(pthread_mutex_trylock(&V.qmu) == 0); pthread_mutex_unlock(&V.qmu); note('i'); return 1; }   // (takes V.qmu itself)
static VkResult vka_host_signal(VkSemaphore s, uint64_t v) { assert(pthread_mutex_trylock(&V.qmu) != 0); note('h'); g_val = v; return VK_SUCCESS; }
static void post_run(void *ops, int n) {}
static void vka_fence_cpu(uint64_t f, pop *ops, int n, void (*run)(void *, int)) { note('c'); }
static void vka_fence_post(uint64_t f, pop *ops, int n, void (*run)(void *, int)) { note('p'); }
static uint64_t failed(VkResult r, uint64_t fence, uint64_t signal) {   // sub_commit after its vkQueueSubmit
    pop *ops = NULL; int n = 0; g_log[0] = 0; g_val = 0;
'''

FAIL_MAIN = r'''
    if (signal) vka_fence_post(signal, ops, n, post_run);
    return fence;
}
int main(void) {
    // the empty batch signals the value through the queue: no host signal, no wait
    failed(-1, 7, 7); assert(!strcmp(g_log, "sp") && g_val == 7 && V.tl_queued == 7);
    // the empty batch fails too: the host signals it, only after the queue is idle
    g_submit_r = -1; failed(-1, 9, 9); assert(!strcmp(g_log, "sihp") && g_val == 9 && V.tl_queued == 9);
    // no signal: nothing to queue
    failed(-1, 10, 0); assert(!strcmp(g_log, ""));
    // a lost device: nothing submitted or signalled, the effects run on the CPU
    g_hung = 1; failed(-4, 11, 11); assert(!strcmp(g_log, "c"));
    return 0;
}
'''


class FailedSubmission(unittest.TestCase):
    def test_signal_through_the_queue(self) -> None:
        source = EXEC.read_text()
        body = source[source.index('static uint64_t sub_commit('):]
        start = body.index('    if (r) {\n        static _Atomic int nred;')
        end = body.index('    if (signal) vka_fence_post(signal, ops, n, post_run, cut);', start)
        build_and_run(self, FAIL_PRELUDE + body[start:end] + FAIL_MAIN)


class AnnouncedStores(unittest.TestCase):
    """post_run's event, counter and timestamp stores into guest memory announce themselves (dm_guest_write_prepare) as oq_done's does: unannounced, a store into a
    write-protected page faulted and released the run of protected pages around it as written, and their textures were checked or uploaded again."""
    def test_every_store_is_prepared(self) -> None:
        source = EXEC.read_text()
        body = source[source.index('static void post_run('):]
        body = body[:body.index('\n}\n')]
        stores = [ln for ln in body.splitlines() if 'memcpy((void *)(uintptr_t)ops[i].addr' in ln or '*v += ops[i].v' in ln]
        self.assertEqual(len(stores), 3, stores)
        for ln in stores:
            store = ln.index('memcpy(') if 'memcpy(' in ln else ln.index('if (ops[i].mode')
            self.assertIn('dm_guest_write_prepare(', ln[:store], ln.strip())


PERF = REPO / 'engine/gfx/vk_android/vka_perf.c'
PERF_PRELUDE = r'''
#define _GNU_SOURCE
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <unistd.h>
#define VLOG(...) do { if (0) printf(__VA_ARGS__); } while (0)
#define VRED(...) ((void)0)
#define VKA_ENV(key, def) (def)
static atomic_int g_opens;
static int fake_mgr;
static void *get_mgr(void) { return &fake_mgr; }
static void *create(void *m, const int32_t *t, size_t n, int64_t d) { return &fake_mgr; }
static int target(void *s, int64_t d) { return 0; }
static int threads(void *s, const int32_t *t, size_t n) { return 0; }
static void *fake_dlopen(void) { atomic_fetch_add(&g_opens, 1); usleep(2000); return &fake_mgr; }   // (the lookup takes a while: other threads come meanwhile)
static void *fake_dlsym(const char *n) {
    return !strcmp(n, "APerformanceHint_getManager") ? (void *)get_mgr : !strcmp(n, "APerformanceHint_createSession") ? (void *)create
         : !strcmp(n, "APerformanceHint_updateTargetWorkDuration") ? (void *)target : !strcmp(n, "APerformanceHint_reportActualWorkDuration") ? (void *)target
         : !strcmp(n, "APerformanceHint_setThreads") ? (void *)threads : NULL;
}
#define dlopen(n, f) fake_dlopen()
#define dlsym(h, n) fake_dlsym(n)
'''
PERF_MAIN = r'''
enum { NT = 8 };
static pthread_barrier_t g_go;
static void *frame_thread(void *a) { pthread_barrier_wait(&g_go); vka_perf_thread(0); vka_perf_thread(0); return NULL; }
int main(void) {
    pthread_t t[NT]; pthread_barrier_init(&g_go, NULL, NT);
    for (int i = 0; i < NT; i++) pthread_create(&t[i], NULL, frame_thread, NULL);
    for (int i = 0; i < NT; i++) pthread_join(t[i], NULL);
    printf("%d of %d threads in the session, %d lookups\n", g_nt, NT, atomic_load(&g_opens));
    assert(g_nt == NT && atomic_load(&g_opens) == 1 && g_s);
    return 0;
}
'''


class PerfSessionJoin(unittest.TestCase):
    """Threads that reach vka_perf_thread together all join the ADPF session: the lookup runs once (pthread_once), and the others wait for it instead of
    returning with nothing while it ran (they were marked as done and never joined)."""
    def test_concurrent_threads_all_join(self) -> None:
        source = PERF.read_text()
        start = source.index('typedef struct APerformanceHintManager')
        end = source.index('// Once per frame', start)
        build_and_run(self, PERF_PRELUDE + source[start:end] + PERF_MAIN)


if __name__ == '__main__':
    unittest.main()
