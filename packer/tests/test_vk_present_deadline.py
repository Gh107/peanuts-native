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
        source = (ROOT / 'engine/gfx/vk_android/vka_present.c').read_text()
        timing_at = source.index('uint64_t want = 0, period =', source.index('static int present_one('))
        timing_end = source.index('// The frame done on the GPU', timing_at) if timing_at < source.index('// The frame done on the GPU') else 0
        submit_at = source.index('void vka_qhold_add(int k, uint64_t ns); uint64_t th0 = now_ns();')
        end = source.index('    g_fr[k].held = im;', submit_at)
        # Include an early scheduling block when testing the old ordering, so
        # the same harness reproduces its stale deadline rather than duplicating
        # the corrected algorithm in the test.
        early = source[timing_at:timing_end] if timing_at < submit_at else ''
        tail = source[submit_at:end]
        preamble = r'''
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#include <stdatomic.h>
#include "engine/include/pn_scheduler.h"
typedef int VkResult;
enum { VK_ERROR_DEVICE_LOST = -4, VK_STRUCTURE_TYPE_PRESENT_TIMES_INFO_GOOGLE = 1,
       VK_STRUCTURE_TYPE_PRESENT_INFO_KHR = 2 };
typedef struct { uint32_t presentID; uint64_t desiredPresentTime; } VkPresentTimeGOOGLE;
typedef struct { int sType; const void *pNext; unsigned swapchainCount; const VkPresentTimeGOOGLE *pTimes; } VkPresentTimesInfoGOOGLE;
typedef struct { int sType; const VkPresentTimesInfoGOOGLE *pNext; unsigned waitSemaphoreCount;
    const int *pWaitSemaphores; unsigned swapchainCount; const int *pSwapchains; const uint32_t *pImageIndices; } VkPresentInfoKHR;
static struct { int q, qmu, display_timing, pq; } V = {1, 1, 1, 2};
static struct { int fence; } g_fr[1];
static int g_sdone[1], g_swap, g_swap_mailbox, g_fg_on, g_fg_n, fg_grid_on, present_deadline_on = 1, present_queue_on = 1, g_pq_ok, on_queue;
#define PRES_LIVE_BOOL(field, def) (field##_on)
static int present_grid_on(void) { return 1; }
static int present_trace_on(void) { return 0; }
static uint64_t g_refresh_ns = 8437500, g_last_desired;
static PnPanel g_panel;
static PnPanelGrid g_grid;
static PnMeterLead g_lead;
static _Atomic uint32_t g_grid_timed, g_grid_late, g_grid_presents;
static _Atomic uint64_t g_presentation_deadline; // PEANUTS: current display metadata
static uint64_t test_now, queue_delay, wait_delay, deadline, metered; static uint32_t ticket = 7; static double hold;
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
    assert(deadline >= test_now); presented++; return 0;
}
static uint64_t test_near(uint64_t anchor, uint64_t r, uint64_t t) {
    if (t >= anchor) return anchor + (t - anchor + r / 2) / r * r;
    uint64_t back = (anchor - t + r / 2) / r * r;
    return anchor > back ? anchor - back : anchor;
}
static uint64_t test_up(uint64_t anchor, uint64_t r, uint64_t t) {
    if (t >= anchor) return anchor + (t - anchor + r - 1) / r * r;
    return anchor - (anchor - t) / r * r;
}
static uint32_t test_hold(uint64_t period_ns, uint64_t r) {
    if (!r || !period_ns) return 0;
    uint64_t n = (period_ns + r / 2) / r;
    uint64_t d = n * r > period_ns ? n * r - period_ns : period_ns - n * r;
    return n >= 1 && n <= 64 && d * 100 <= r * 15 ? (uint32_t)n : 0;
}
uint64_t pn_sched_panel_grid_next_deadline(PnPanelGrid *g, uint64_t anchor, uint64_t r, uint64_t period_ns, uint64_t now, uint64_t deadline_ns, int32_t *late) {
    uint32_t hold = test_hold(period_ns, r);
    if (late) *late = 0;
    if (!hold || !anchor) { g->last = 0; return 0; }
    uint64_t lead = deadline_ns > r / 2 ? deadline_ns : r / 2;
    uint64_t first = now + lead, t = g->last ? test_near(anchor, r, g->last + (uint64_t)hold * r) : 0;
    if (t < first || t > first + 8ull * hold * r) { if (late) *late = g->last != 0; t = test_up(anchor, r, first); }
    g->last = t;
    return t;
}
/* the rule itself: crates/rt-scheduler/tests/meter_tests.rs. Here: which images are given to it, and with what hold */
uint64_t pn_sched_panel_meter_next(PnPanelGrid *g, uint64_t anchor, uint64_t r, uint64_t period_ns, uint64_t now, uint64_t deadline_ns, int32_t *late) {
    (void)anchor; *late = 0; metered = period_ns; assert(now == test_now);
    return g->last = now + deadline_ns + r;
}
/* the learned lead: crates/rt-scheduler/tests/meter_lead_tests.rs. Here: frame generation's images are planned with it and noted with their desired time */
static uint64_t noted;
uint64_t pn_sched_meter_lead(PnMeterLead *l, uint64_t reported, uint64_t r) { (void)r; return l->lead = reported; }
void pn_sched_meter_queued(PnMeterLead *l, uint64_t desired, uint64_t now) { (void)l; assert(now == test_now); noted = desired; }
static struct { VkResult (*vkQueueSubmit)(int, int, const void *, int);
    VkResult (*vkQueuePresentKHR)(int, const VkPresentInfoKHR *); } vk = {submit, present};
typedef struct { double period, hold; uint64_t ticket; } item;
static void exercise(void) {
    item value = {1. / 120, hold, ticket}; const item *it = &value;
    uint32_t idx = 0; unsigned k = 0; int si = 0; VkResult r;
'''
        body = early + '\n    test_now += wait_delay;\n' + tail + '\n    (void)pr;\n}\n'
        cases = r'''
int nxhost_fps_limit_get(void) { return 30; }
static void reset(void) {
    const uint64_t anchor = 1000000000;
    g_panel.period = g_refresh_ns; g_panel.last = anchor;
    g_grid.last = anchor; g_last_desired = 0;
    g_grid_timed = g_grid_late = g_grid_presents = 0;
    test_now = anchor + 2000000; queue_delay = wait_delay = deadline = 0;
    submit_error = hung = submitted = presented = unlocked = 0;
}
int main(void) {
    // The next four-refresh target is 33.75 ms after the anchor. A wait
    // consumes its half-refresh submission margin; the old code gave the
    // compositor an already elapsed deadline and still counted zero late.
    for (int phase = 0; phase < 3; phase++) {
        reset();
        wait_delay = phase == 0 ? 30000000 : phase == 2 ? 20000000 : 0;
        queue_delay = phase == 1 ? 30000000 : phase == 2 ? 10000000 : 0;
        exercise();
        assert(submitted == 1 && presented == 1 && unlocked == 1);
        assert(g_grid_timed == 1 && g_grid_presents == 1 && g_grid_late == 1);
    }
    reset(); exercise();
    assert(g_grid_late == 0 && deadline == 1000000000 + 4 * g_refresh_ns - g_refresh_ns / 2);
    // PEANUTS: the API timestamp is still future, but Android's 11.333 ms queue deadline has elapsed for the old target.
    reset(); g_presentation_deadline = 11333333; test_now = 1000000000 + 27000000; exercise();
    assert(g_grid_late == 1 && g_grid.last >= test_now + g_presentation_deadline);
    // DM_VK_FG_GRID: a generated image (ticket 0) and the game frame after it both take the panel's grid, with frame generation's own hold
    g_fg_on = g_fg_n = fg_grid_on = 1; hold = 1. / 60;
    for (ticket = 0; ticket <= 7; ticket += 7) {
        reset(); metered = noted = 0; exercise();
        assert(metered / 1000 == 16666 && noted == deadline && deadline == test_now + g_presentation_deadline + g_refresh_ns - g_refresh_ns / 2 && !g_last_desired);
        assert(g_grid_timed == (ticket != 0) && g_grid_presents == (ticket != 0));
    }
    // The queue for presents alone: with the driver's and the surface's word for it, switched on, and only with frame generation. The times stay the same
    for (int c = 0; c < 16; c++) {
        g_pq_ok = c & 1; present_queue_on = c >> 1 & 1; g_fg_on = c >> 2 & 1; submit_error = 0; reset(); submit_error = c & 8 ? -1 : 0; on_queue = 0; exercise();
        assert(unlocked == 1 && presented == !submit_error && (submit_error || on_queue == ((c & 7) == 7 ? V.pq : V.q)));
        assert(submit_error || !g_fg_on || deadline == test_now + g_presentation_deadline + g_refresh_ns - g_refresh_ns / 2);
    }
    g_pq_ok = 0; g_fg_on = present_queue_on = 1;
    // A game frame without generated images is held to the frame limit (30), as without frame generation
    ticket = 7; g_fg_n = 0; hold = 1. / 120; reset(); metered = 0; exercise(); assert(metered == 33333333);
    // Switched off, or with frame generation off, the rule is not asked
    g_fg_n = 1; fg_grid_on = 0; reset(); metered = noted = 0; g_last_desired = test_now + 20000000; hold = 1. / 60; exercise(); assert(!metered && g_last_desired > test_now + 36000000);
    g_fg_on = 0; fg_grid_on = 1; hold = 0; reset(); exercise(); assert(!metered && !noted && g_grid_timed == 1);
    g_presentation_deadline = 0;
    reset(); submit_error = -1; exercise();
    assert(submitted == 1 && !presented && unlocked == 1 && !g_grid_presents);
    reset(); hung = 1; exercise();
    assert(!submitted && !presented && unlocked == 1 && !g_grid_presents);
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
        tail = src[tail:src.index('    if (pr == VK_ERROR_OUT_OF_DATE_KHR)', tail)]
        code = r'''
#include <assert.h>
#include <stdatomic.h>
#include <stdint.h>
#include <vulkan/vulkan_core.h>
static struct { VkFence fence; VkSemaphore acq; void *held; int submitted; } g_fr[1];
static struct { VkDevice dev; } V;
static int signalled = 1, waits, swaps = 1, lost, sems = 1, made = 1;
static int vka_hung(void) { return lost; }
static void swap_destroy(int surface_too) { (void)surface_too; swaps = 0; }
static VkResult wait_fences(VkDevice d, uint32_t n, const VkFence *f, VkBool32 all, uint64_t t) {
    (void)d; (void)n; (void)f; (void)all; (void)t; assert(++waits < 100); return signalled ? VK_SUCCESS : VK_TIMEOUT;
}
static void destroy_sem(VkDevice d, VkSemaphore s, const VkAllocationCallbacks *a) { (void)d; (void)a; assert(s == g_fr[0].acq); sems--; }
static VkResult create_sem(VkDevice d, const VkSemaphoreCreateInfo *ci, const VkAllocationCallbacks *a, VkSemaphore *s) {
    (void)d; (void)ci; (void)a; sems++; *s = (VkSemaphore)(uintptr_t)++made; return VK_SUCCESS;
}
static struct { PFN_vkWaitForFences vkWaitForFences; PFN_vkDestroySemaphore vkDestroySemaphore; PFN_vkCreateSemaphore vkCreateSemaphore; } vk = {wait_fences, destroy_sem, create_sem};
#define VRED(...) ((void)0)
#define vka_ctl_shot_done(f) ((void)0)
#define vka_rb_submitted(f, ok) ((void)0)
#define vka_device_lost(what) (lost = 1)
static int present(VkResult submit) {
    unsigned k = 0; int rb = 0; void *im = 0;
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
