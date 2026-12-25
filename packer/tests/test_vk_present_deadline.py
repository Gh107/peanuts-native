# exercise the production present scheduling block with controlled queue delays.
"""A present deadline must use readiness after GPU and queue waits."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class PresentDeadline(unittest.TestCase):
    @unittest.skipUnless(shutil.which('cc'), 'C compiler required')
    def test_post_submit_deadline_and_error_paths(self):
        source = (ROOT / 'engine/gfx/vk_android/vka_present.c').read_text(encoding='utf-8')
        submit_at = source.index('void vka_qhold_add(int k, uint64_t ns); uint64_t th0 = now_ns();')
        end = source.index('    g_fr[k].held = im;', submit_at)
        tail = source[submit_at:end]
        preamble = r'''
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#include <stdatomic.h>
#include "engine/include/pn_scheduler.h"
typedef int VkResult; typedef uint64_t VkSemaphore, VkSwapchainKHR;
enum { VK_ERROR_DEVICE_LOST = -4, VK_STRUCTURE_TYPE_PRESENT_TIMES_INFO_GOOGLE = 1,
       VK_STRUCTURE_TYPE_PRESENT_INFO_KHR = 2 };
typedef struct { uint32_t presentID; uint64_t desiredPresentTime; } VkPresentTimeGOOGLE;
typedef struct { int sType; const void *pNext; unsigned swapchainCount; const VkPresentTimeGOOGLE *pTimes; } VkPresentTimesInfoGOOGLE;
typedef struct { int sType; const VkPresentTimesInfoGOOGLE *pNext; unsigned waitSemaphoreCount;
    const VkSemaphore *pWaitSemaphores; unsigned swapchainCount; const VkSwapchainKHR *pSwapchains; const uint32_t *pImageIndices; } VkPresentInfoKHR;
static struct { int q, qmu, display_timing, pq; } V = {1, 1, 1, 2};
static struct { int fence; } g_fr[1];
static struct { uint64_t handle, drawn[1]; int mailbox, own_queue; struct { uint64_t refresh; } rate; } g_sc = {.rate = {8437500}};
static int g_fg_on, g_fg_n, fg_grid_on, present_deadline_on = 1, present_queue_on = 1, on_queue;
#define PRES_LIVE_BOOL(field, def) (field##_on)
static int present_grid_on(void) { return 1; }
static int present_trace_on(void) { return 0; }
static PnPresentClock g_clock;
static _Atomic uint32_t g_grid_timed, g_grid_late, g_grid_presents;
static _Atomic uint64_t g_presentation_deadline; // PEANUTS: current display metadata
static uint64_t test_now, queue_delay, wait_delay, deadline; static uint32_t ticket = 7; static double hold;
static int submit_error, hung, submitted, presented, unlocked;
int nxhost_fps_limit_get(void);
static uint64_t now_ns(void) { return test_now; }
static int vka_hung(void) { return hung; }
#define VKA_ENV(k, fallback) (fallback)
#define VLOG(...) ((void)0) /* PEANUTS: diagnostic sink absent from this clock fixture. */
static void pthread_mutex_unlock(int *mu) { assert(mu == &V.qmu); unlocked++; }
void vka_qhold_add(int k, uint64_t ns) { (void)k; (void)ns; }
static VkResult submit(int q, int n, const void *si, int fence) {
    (void)q; (void)n; (void)si; (void)fence;
    assert(!unlocked); submitted++; test_now += queue_delay; return submit_error;
}
static VkResult present(int q, const VkPresentInfoKHR *pi) {
    // On the replay's queue with its lock held, on the one for presents alone without it: Android waits in there
    on_queue = q; assert(submitted && unlocked == (q == V.pq) && pi->pNext);
    const VkPresentTimeGOOGLE *pt = pi->pNext->pTimes;
    assert(pt->presentID == ticket); deadline = pt->desiredPresentTime;
    presented++; return 0;
}
/* the rule itself: crates/rt-scheduler/tests/present_time.rs. Here: what it is asked, when, and what becomes of its answer */
static PnPresentImage asked; static PnPresentTime answer;
PnPresentTime pn_sched_present_time(PnPresentClock *clock, const PnPresentImage *image) {
    assert(clock == &g_clock && submitted && !presented); asked = *image; return answer;
}
static struct { VkResult (*vkQueueSubmit)(int, int, const void *, int);
    VkResult (*vkQueuePresentKHR)(int, const VkPresentInfoKHR *); } vk = {submit, present};
typedef struct { double period, hold; uint64_t ticket; } item;
static void exercise(void) {
    item value = {1. / 120, hold, ticket}; const item *it = &value;
    uint32_t idx = 0; unsigned k = 0; int si = 0; VkResult r;
'''
        body = '\n    test_now += wait_delay;\n' + tail + '\n    (void)pr;\n}\n'
        cases = r'''
int nxhost_fps_limit_get(void) { return 30; }
static void reset(void) {
    g_grid_timed = g_grid_late = g_grid_presents = 0;
    test_now = 1002000000; queue_delay = wait_delay = deadline = 0;
    submit_error = hung = submitted = presented = unlocked = 0;
    asked = (PnPresentImage){0}; answer = (PnPresentTime){.want = 5, .grid = 6, .late = 1};
}
int main(void) {
    // The time is chosen after every wait. One chosen before them gave the compositor an already elapsed deadline and still counted zero late
    g_presentation_deadline = 11333333;
    for (int phase = 0; phase < 3; phase++) {
        reset();
        wait_delay = phase == 0 ? 30000000 : phase == 2 ? 20000000 : 0;
        queue_delay = phase == 1 ? 30000000 : phase == 2 ? 10000000 : 0;
        exercise();
        assert(submitted == 1 && presented == 1 && unlocked == 1);
        assert(asked.now == 1032000000 && asked.refresh == g_sc.rate.refresh && asked.period == 8333333 && asked.limit == 30 && asked.deadline == 11333333);
        assert(asked.game && asked.grid_on && !asked.framegen && !asked.generated && !asked.fg_grid_on);
        assert(deadline == 5 && g_grid_timed == 1 && g_grid_presents == 1 && g_grid_late == 1);
    }
    present_deadline_on = 0; reset(); answer = (PnPresentTime){0}; exercise();
    assert(!asked.deadline && !deadline && !g_grid_timed && g_grid_presents == 1 && !g_grid_late);
    present_deadline_on = 1;
    // A generated image (ticket 0) and the game frame after it both ask with frame generation's own hold; the counts are of game frames
    g_fg_on = g_fg_n = fg_grid_on = 1; hold = 1. / 60;
    for (ticket = 0; ticket <= 7; ticket += 7) {
        reset(); exercise();
        assert(asked.period == 16666666 && asked.framegen && asked.generated && asked.fg_grid_on && asked.game == (ticket != 0) && deadline == 5);
        assert(g_grid_timed == (ticket != 0) && g_grid_presents == (ticket != 0));
    }
    // The queue for presents alone: with the driver's and the surface's word for it, switched on, and only with frame generation. The times stay the same
    for (int c = 0; c < 16; c++) {
        g_sc.own_queue = c & 1; present_queue_on = c >> 1 & 1; g_fg_on = c >> 2 & 1; reset(); submit_error = c & 8 ? -1 : 0; on_queue = 0; exercise();
        assert(unlocked == 1 && presented == !submit_error && (submit_error || on_queue == ((c & 7) == 7 ? V.pq : V.q)));
        assert(submit_error || deadline == 5);
    }
    g_sc.own_queue = 0;
    reset(); submit_error = -1; exercise();
    assert(submitted == 1 && !presented && unlocked == 1 && !g_grid_presents && !asked.now);
    reset(); hung = 1; exercise();
    assert(!submitted && !presented && unlocked == 1 && !g_grid_presents && !asked.now);
    return 0;
}
'''
        with tempfile.TemporaryDirectory() as td:
            src, exe = Path(td) / 'present.c', Path(td) / 'present'
            src.write_text(preamble + body + cases)
            compiled = subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-I', str(ROOT), str(src), '-o', str(exe)], capture_output=True, text=True)
            self.assertEqual(compiled.returncode, 0, compiled.stderr)
            ran = subprocess.run([str(exe)], capture_output=True, text=True)
            self.assertEqual(ran.returncode, 0, ran.stderr)


    @unittest.skipUnless(shutil.which('cc'), 'C compiler required')
    def test_failed_submission_frees_its_slot(self):
        # A failed submission leaves frame k's fence reset: the next wait for slot k must not spin on it, and the acquired image and semaphore are rebuilt
        src = (ROOT / 'engine/gfx/vk_android/vka_present.c').read_text(encoding='utf-8')
        one = src.index('static int present_one(')
        wait = src.index('    VkResult rb_fw = VK_SUCCESS;', one)
        wait = src[wait:src.index('    if (vka_hung())', wait)]
        tail = src.index('    g_fr[k].held = im;', one)
        tail = src[tail:src.index('    if (pr == VK_ERROR_OUT_OF_DATE_KHR ', tail)]
        code = r'''
#include <assert.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <vulkan/vulkan_core.h>
static struct { VkFence fence; VkSemaphore acq; void *held; int submitted; } g_fr[1];
static struct { VkDevice dev; } V;
static int signalled = 1, waits, swaps = 1, lost, sems = 1, made = 1;
static int vka_hung(void) { return lost; }
static void swap_destroy(bool surface_too) { (void)surface_too; swaps = 0; }
static VkResult wait_fences(VkDevice d, uint32_t n, const VkFence *f, VkBool32 all, uint64_t t) {
    (void)d; (void)n; (void)f; (void)all; (void)t; assert(++waits < 100); return signalled ? VK_SUCCESS : VK_TIMEOUT;
}
static void destroy_sem(VkDevice d, VkSemaphore s, const VkAllocationCallbacks *a) { (void)d; (void)a; assert(s == g_fr[0].acq); sems--; }
static VkResult create_sem(VkDevice d, const VkSemaphoreCreateInfo *ci, const VkAllocationCallbacks *a, VkSemaphore *s) {
    (void)d; (void)ci; (void)a; sems++; *s = (VkSemaphore)(uintptr_t)++made; return VK_SUCCESS;
}
static struct { PFN_vkWaitForFences vkWaitForFences; PFN_vkDestroySemaphore vkDestroySemaphore; PFN_vkCreateSemaphore vkCreateSemaphore; } vk = {wait_fences, destroy_sem, create_sem};
#define VRED(...) ((void)0)
#define PN_SCHED(call, without) (without)   // DM_VK_LATENCY has its own tests
#define vka_wd_presented() ((void)0)
#define vka_ctl_shot_done(f) ((void)0)
#define vka_rb_submitted(f, ok) ((void)0)
#define vka_device_lost(what) (lost = 1)
static int present(VkResult submit) {
    unsigned k = 0; int rb = 0; void *im = 0; const struct { uint64_t ticket; } item = {1}, *it = &item;
''' + wait + r'''
    (void)rb_fw;
    signalled = 0;   // vkResetFences
    VkResult r = submit, pr = r;
    if (!r) signalled = 1;   // the GPU finishes the submission
''' + tail + r'''
    return 1;
}
int main(void) {
    g_fr[0].acq = (VkSemaphore)(uintptr_t)1;
    assert(present(VK_SUCCESS) && swaps && sems == 1);
    assert(!present(VK_ERROR_OUT_OF_DEVICE_MEMORY));
    int swapped = !swaps; VkSemaphore acq = g_fr[0].acq; waits = 0; swaps = 1;
    assert(present(VK_SUCCESS) && !waits);   // the unsignalled fence is not waited for (before the fix: wait_fences' assert, the endless wait)
    assert(swapped && sems == 1 && acq == (VkSemaphore)(uintptr_t)2);   // the failed present gave its image back and replaced the semaphore
    assert(!present(VK_ERROR_DEVICE_LOST) && lost && swaps);       // a lost device keeps the swapchain: nothing more is presented
    return 0;
}
'''
        with tempfile.TemporaryDirectory() as td:
            exe = Path(td) / 'present'
            compiled = subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-I', str(ROOT / 'third_party/vulkan-headers/include'),
                                       '-x', 'c', '-', '-o', str(exe)], input=code, capture_output=True, text=True)
            self.assertEqual(compiled.returncode, 0, compiled.stderr)
            ran = subprocess.run([str(exe)], capture_output=True, text=True, timeout=30)
            self.assertEqual(ran.returncode, 0, ran.stderr)


if __name__ == '__main__':
    unittest.main()
