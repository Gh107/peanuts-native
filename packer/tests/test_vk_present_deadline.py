# exercise the production present scheduling block with controlled queue delays.
"""A present deadline must use readiness after GPU and queue waits."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


@unittest.skipUnless(shutil.which('cc'), 'C compiler required')
class PresentDeadline(unittest.TestCase):
    def test_gate_budget_includes_queue_unlock(self):
        present = (ROOT / 'engine/gfx/vk_android/vka_present.c').read_text(encoding='utf-8')
        dev = (ROOT / 'engine/gfx/vk_android/vka_dev.c').read_text(encoding='utf-8')
        loop = present.index('\n', present.index('uint64_t gw_ns ='))
        drain = dev.index('int vka_gate_drain_until')
        self.run_c(r'''
#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <stdint.h>
#include <time.h>
static int g_gate_up = 1, g_gate_in = 1, g_gate_out, g_gmu, waits;
static struct { int qmu; } V;
static uint64_t now, delay;
static uint64_t now_ns(void) { return now; }
static int vka_hung(void) { return 0; }
static int vka_gate_pending(void) { return g_gate_in - g_gate_out; }
static void pthread_mutex_lock(int *mu) { (void)mu; }
static void pthread_mutex_unlock(int *mu) { if (mu == &V.qmu) now += delay; }
#define pthread_cond_timedwait(cv, mu, dl) do { waits++; g_gate_out++; } while (0)
''' + dev[drain:dev.index('\n}', drain) + 2] + r'''
static int exercise(uint64_t unlock_delay) {
    uint64_t gw_ns = 30000000, gw_until = now_ns() + gw_ns;
    int gw_had = 0, gw_left = 0;
    delay = unlock_delay; waits = g_gate_out = 0;
''' + present[loop:present.index('\n    }', loop) + 6] + r'''
    assert(gw_had);
    return waits;
}
int main(void) {
    assert(exercise(1) == 1);
    assert(exercise(30000000) == 0);
    assert(exercise(30000001) == 0);
    return 0;
}
''')

    def test_post_submit_deadline_and_error_paths(self):
        source = (ROOT / 'engine/gfx/vk_android/vka_present.c').read_text(encoding='utf-8')
        submit_at = source.index('void vka_qhold_add(int k, uint64_t ns); uint64_t th0 = now_ns();')
        end = source.index('\ncomplete:', submit_at)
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
_Atomic uint64_t dm_present_ns;   // hle_thread.c: DM_HITCH_DUMP's clock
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
    uint32_t idx = 0; unsigned k = 0; int si = 0; VkResult r, pr = 0;
'''
        body = '\n    test_now += wait_delay;\n' + tail + '\n    (void)pr;\n}\n'
        cases = r'''
int nxhost_fps_limit_get(void) { return 30; }
static void reset(void) {
    g_grid_timed = g_grid_late = g_grid_presents = 0;
    test_now = 1002000000; queue_delay = wait_delay = deadline = 0; dm_present_ns = 0;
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
        assert(unlocked == 1 && presented == !submit_error && (submit_error || on_queue == (g_sc.own_queue && present_queue_on ? V.pq : V.q)));
        assert(submit_error || deadline == 5);
    }
    g_sc.own_queue = 0;
    reset(); submit_error = -1; exercise();
    assert(submitted == 1 && !presented && unlocked == 1 && !g_grid_presents && !asked.now && !dm_present_ns);
    reset(); exercise();
    assert(dm_present_ns == test_now);   // the hitch dump counts from this present
    reset(); hung = 1; exercise();
    assert(!submitted && !presented && unlocked == 1 && !g_grid_presents && !asked.now);
    return 0;
}
'''
        self.run_c(preamble + body + cases)

    def run_c(self, code):
        with tempfile.TemporaryDirectory() as td:
            src, exe = Path(td) / 'present.c', Path(td) / 'present'
            src.write_text(code)
            compiled = subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', '-I', str(ROOT), str(src), '-o', str(exe)], capture_output=True, text=True)
            self.assertEqual(compiled.returncode, 0, compiled.stderr)
            ran = subprocess.run([str(exe)], capture_output=True, text=True)
            self.assertEqual(ran.returncode, 0, ran.stderr)


CC = ["cc"] if shutil.which("cc") else ["zig", "cc"]


@unittest.skipUnless(shutil.which(CC[0]), "C compiler required")
class SlotRecovery(unittest.TestCase):
    def run_slot(self, code):
        with tempfile.TemporaryDirectory() as td:
            src, exe = Path(td) / "slot.c", Path(td) / "slot.exe"
            src.write_text(code, encoding="utf-8")
            subprocess.run(CC + ["-std=c11", "-Wall", "-Werror", "-I", str(ROOT / "third_party/vulkan-headers/include"),
                                 str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True, timeout=30)

    def test_wait_and_acquire_errors_before_submit(self):
        src = (ROOT / 'engine/gfx/vk_android/vka_present.c').read_text(encoding='utf-8')
        wait = src.index('    int rb = atomic_load_explicit(&vka_rb_on', src.index('static int present_one('))
        acquire = src.index('\n', src.index('g_fg_acq_ns += acq_dt;'))
        code = r'''
#include <assert.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <vulkan/vulkan_core.h>
enum { PN_ACQ_TIMEOUTS = 8 };
static int pn_sched_acq_timeout(int *in_a_row, int timed_out) { (void)in_a_row; (void)timed_out; return 0; }   // rt-scheduler has its own tests
static struct { VkFence fence; } g_fr[1];
static int g_acq_to;
static _Atomic int vka_rb_on = 1;
static int lost, drops, polls, acquires;
static struct { bool renew; } g_sc;
static VkResult polled;
#define VRED(...) ((void)0)
#define vka_device_lost(what) (lost++)
#define vka_tex_drop(im) (drops++)
#define pn_vkb_swapchain_suboptimal(presenter, chain, window) ((void)0)   // crates/rt-vk-backend has its tests
#define pn_vkb_pane_slot(k,submitted) ((void)(k))
static void vka_rb_poll(VkFence fence, VkResult r) { (void)fence; polled = r; polls++; }
static int present(VkResult rb_fw, VkResult r) {
    int k = 0;
''' + src[wait:src.index('    if (g_fr[k].held)', wait)] + r'''
    acquires++;
''' + src[acquire:src.index('    // DM_RES_SCALE', acquire)] + r'''
    return 1;
}
int main(void) {
    assert(!present(VK_ERROR_OUT_OF_HOST_MEMORY, VK_SUCCESS));
    assert(!polls && !acquires && !lost && drops == 1);
    assert(present(VK_SUCCESS, VK_SUCCESS));
    assert(polls == 1 && polled == VK_SUCCESS && acquires == 1);
    assert(!present(VK_SUCCESS, VK_ERROR_OUT_OF_DATE_KHR) && g_sc.renew && !lost);
    assert(!present(VK_ERROR_DEVICE_LOST, VK_SUCCESS));
    assert(polls == 3 && polled == VK_ERROR_DEVICE_LOST && acquires == 2 && lost == 1);
    assert(!present(VK_SUCCESS, VK_ERROR_DEVICE_LOST) && lost == 2);
    return 0;
}
'''
        self.run_slot(code)

    def test_failed_submission_frees_its_slot(self):
        src = (ROOT / 'engine/gfx/vk_android/vka_present.c').read_text(encoding='utf-8')
        one = src.index('static int present_one(')
        slot = next(line for line in src.splitlines() if '} g_fr[NFRAME];' in line)
        policy = src.index('static VkFence acq_fence(')
        policy = src[policy:src.index('\n}', policy) + 2]
        wait = src.index('    VkResult rb_fw = VK_SUCCESS;', one)
        wait = src[wait:src.index('    if (g_fr[k].held)', wait)]
        begin = src.index('    g_fr[k].submitted = 0;', one)
        begin = src[begin:src.index('    uint64_t acq_dt', begin)]
        cpu = src.index('    if (af) {', one)
        cpu = src[cpu:src.index('\n    }', cpu) + 6]
        end = src.index('    r = vk.vkEndCommandBuffer(cb);', one)
        end = src[end:src.index('    VkSemaphore ws[2]', end)]
        tail = src.index('complete:', one)
        tail = src[tail:src.index('    if (pr == VK_ERROR_OUT_OF_DATE_KHR ', tail)]
        code = r'''
#include <assert.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <vulkan/vulkan_core.h>
typedef void vka_img;
enum { PN_ACQ_FENCE_NONE, PN_ACQ_FENCE_TAKE, PN_ACQ_FENCE_RESET, NFRAME = 1 };
''' + slot + r'''
static struct { VkDevice dev; VkQueue q; int qmu; } V;
static struct { uint64_t handle; } g_sc;
static int signalled = 1, waits, swaps = 1, lost, submits, acquires, fail_end, fail_begin;
static int cpu_wait_on, statuses, resets, cpu_waits, replaced, outstanding, locked, published, logs;
static VkResult create_error, wait_error, fence_status = VK_NOT_READY, reset_error;
static VkFence acquired_with;
static _Atomic int vka_rb_on;
static uint64_t g_fg_acq_ns;
static uint64_t now_ns(void) { return 1; }
static int vka_hung(void) { return lost; }
static void swap_destroy(bool surface_too) { (void)surface_too; swaps = 0; }
static VkResult wait_fences(VkDevice d, uint32_t n, const VkFence *f, VkBool32 all, uint64_t t) {
    (void)d; (void)n; (void)all; (void)t; assert(!locked);
    if (*f == g_fr[0].acqf) { assert(*f && *f == acquired_with); cpu_waits++; return VK_SUCCESS; }
    assert(*f == g_fr[0].fence && ++waits < 100 && signalled);
    if (!wait_error) outstanding = 0;
    return wait_error;
}
static void destroy(VkDevice d, VkSemaphore sem, const VkAllocationCallbacks *a) {
    assert(!swaps && sem && sem == g_fr[0].acq);
    outstanding = 0;
    replaced++;
}
static VkResult create(VkDevice d, const VkSemaphoreCreateInfo *si, const VkAllocationCallbacks *a, VkSemaphore *sem) {
    assert(!outstanding && !g_fr[0].acq && si->sType == VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO);
    *sem = (VkSemaphore)(uintptr_t)(10 + replaced);
    return create_error;
}
static VkResult acquire(VkDevice d, VkSwapchainKHR sc, uint64_t t, VkSemaphore sem, VkFence f, uint32_t *idx) {
    (void)d; (void)sc; (void)t; assert(!outstanding && !signalled && sem == g_fr[0].acq);
    *idx = 0; acquired_with = f; acquires++; outstanding = 1; return VK_SUCCESS;
}
static VkResult status(VkDevice d, VkFence f) { (void)d; assert(f == g_fr[0].acqf); statuses++; return fence_status; }
static VkResult reset(VkDevice d, uint32_t n, const VkFence *f) {
    (void)d; assert(n == 1 && *f == g_fr[0].acqf && fence_status == VK_SUCCESS); resets++; return reset_error;
}
static VkResult finish(VkCommandBuffer cb) { (void)cb; return fail_end ? VK_ERROR_OUT_OF_HOST_MEMORY : VK_SUCCESS; }
static struct {
    PFN_vkWaitForFences vkWaitForFences; PFN_vkEndCommandBuffer vkEndCommandBuffer;
    PFN_vkDestroySemaphore vkDestroySemaphore; PFN_vkCreateSemaphore vkCreateSemaphore;
    PFN_vkAcquireNextImageKHR vkAcquireNextImageKHR;
    PFN_vkGetFenceStatus vkGetFenceStatus; PFN_vkResetFences vkResetFences;
} vk = {wait_fences, finish, destroy, create, acquire, status, reset};
typedef PFN_vkVoidFunction PnVkbFn;
static VkResult pn_vkb_slot_begin(VkCommandBuffer cb, uint64_t fence, VkSemaphore *sem, PnVkbFn make) {
    (void)cb; (void)fence; assert(!outstanding && sem == &g_fr[0].acq);
    if (!*sem) {
        VkSemaphoreCreateInfo info = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
        VkSemaphore fresh;
        VkResult r = ((PFN_vkCreateSemaphore)make)(V.dev, &info, NULL, &fresh);
        if (r) return r;
        *sem = fresh;
    }
    if (fail_begin) return VK_ERROR_OUT_OF_HOST_MEMORY;
    signalled = 0;
    return VK_SUCCESS;
}
#define PRES_LIVE_BOOL(field, def) cpu_wait_on
static int pn_sched_acq_fence_use(bool enabled, bool taken, VkResult r) {
    return !enabled ? PN_ACQ_FENCE_NONE : !taken ? PN_ACQ_FENCE_TAKE : r ? PN_ACQ_FENCE_NONE : PN_ACQ_FENCE_RESET;
}
#define pn_sched_acq_took(r) ((r) == VK_SUCCESS)
#define pn_sched_acq_wait_step(r,aw,hung) ((r) == VK_TIMEOUT ? 1 : 0)
#define pn_sched_acq_wait_note(aw,err) ((void)0)
#define pn_vkb_pane_slot(k,submitted) (published = (submitted))
#define vka_rb_poll(f,r) ((void)0)
#define pthread_mutex_lock(m) (locked = 1)
#define VRED_ONCE(...) do { static int seen; if (!seen++) logs++; } while (0)
''' + policy + r'''
#define vka_tex_drop(im) ((void)(im))
#define pthread_mutex_unlock(m) (locked = 0)
#define VRED(...) ((void)0)
#define PN_SCHED(call, without) (without)   // DM_VK_LATENCY has its own tests
#define vka_wd_presented() ((void)0)
#define vka_ctl_shot_done(f) ((void)0)
#define vka_rb_submitted(f, ok) ((void)0)
#define vka_device_lost(what) (lost = 1)
static int present(VkResult submit) {
    unsigned k = 0; void *im = 0; const struct { uint64_t ticket; } item = {1}, *it = &item;
''' + wait + r'''
    (void)rb_fw;
    int rs_lock = 0;
''' + begin + r'''
    (void)t0;
''' + cpu + r'''
''' + end + r'''
    submits++;
    r = submit;
    if (!r) signalled = 1;
    else outstanding = 0;   // Mesa consumed the payload even on failure
''' + tail + r'''
    return 1;
}
int main(void) {
    g_fr[0].acq = (VkSemaphore)(uintptr_t)1;
    g_fr[0].fence = (VkFence)(uintptr_t)2;
    g_fr[0].acqf = (VkFence)(uintptr_t)3;
    assert(present(VK_SUCCESS) && !acquired_with && !statuses && !cpu_waits && !replaced);
    assert(!present(VK_ERROR_OUT_OF_DEVICE_MEMORY) && !swaps && published);
    assert(!g_fr[0].submitted && !g_fr[0].acq && replaced == 1);
    waits = 0; swaps = 1; create_error = VK_ERROR_OUT_OF_HOST_MEMORY;
    assert(!present(VK_SUCCESS) && !waits && !g_fr[0].acq && acquires == 2);
    create_error = VK_SUCCESS; fail_begin = 1;
    assert(!present(VK_SUCCESS) && !published && !outstanding && g_fr[0].acq);
    assert(!present(VK_SUCCESS) && !waits && acquires == 2 && submits == 2);
    fail_begin = 0; cpu_wait_on = 1;
    assert(present(VK_SUCCESS) && acquired_with && cpu_waits == 1 && !statuses);
    // A pending fence belongs to the older acquire, even after a new unfenced frame fails.
    fail_end = 1;
    assert(!present(VK_SUCCESS) && !swaps && submits == 3 && !acquired_with && cpu_waits == 1);
    assert(statuses == 1 && !resets && g_fr[0].acqf_taken && !g_fr[0].acq && replaced == 2);
    fail_end = 0; swaps = 1; cpu_wait_on = 0;
    assert(present(VK_SUCCESS) && replaced == 2 && !acquired_with && statuses == 1 && !published);
    cpu_wait_on = 1;
    assert(present(VK_SUCCESS) && !acquired_with && cpu_waits == 1 && statuses == 2 && !resets);
    fence_status = VK_SUCCESS; reset_error = VK_ERROR_OUT_OF_HOST_MEMORY;
    assert(present(VK_SUCCESS) && !acquired_with && resets == 1 && g_fr[0].acqf_taken);
    reset_error = VK_SUCCESS;
    assert(present(VK_SUCCESS) && acquired_with && resets == 2 && cpu_waits == 2 && replaced == 2);
    assert(!present(VK_ERROR_OUT_OF_HOST_MEMORY) && acquired_with && !swaps && replaced == 3);
    swaps = 1; fence_status = VK_NOT_READY;
    assert(present(VK_SUCCESS) && !acquired_with && replaced == 3 && !published);
    assert(!present(VK_ERROR_DEVICE_LOST) && lost && swaps && replaced == 3);
    return 0;
}
'''
        self.run_slot(code)

    def test_replay_and_frame_generation_do_not_publish_invalid_recordings(self):
        replay = (ROOT / 'engine/gfx/vk_android/vka_exec.c').read_text(encoding='utf-8')
        start = replay.index('    g_cb = pn_vkb_replay_begin(g_slot[k].cb')
        resume_at = replay.index('    g_cb = pn_vkb_replay_resume(', start)
        resume = replay[resume_at:replay.index('    vka_enc_start(g_cb);', resume_at)]
        arg = replay.index('typedef struct { VkCommandBuffer cb; uint32_t q;')
        part = replay.index('static void part_begin(')
        part_begin = replay[arg:replay.index('\n', arg)] + '\n' + replay[part:replay.index('\n}', part) + 2]
        args = replay.index('    part_arg pe =', replay.index('static void chunk(void)'))
        switch = replay.index('    if (!vka_enc_part(', args)
        chunk = replay[args:replay.index('    uint32_t part =', args)] + replay[switch:replay.index('    g_chunk_d0 =', switch)]
        replay = replay[start:replay.index('    vka_gbar_cb(g_cb);', start)]
        frame = (ROOT / 'engine/gfx/vk_android/vka_framegen.c').read_text(encoding='utf-8')
        start = frame.index('    VkCommandBuffer cb = F.fr[k].cb;')
        begin = frame[start:frame.index('    vka_barrier(cb);', start)]
        stop = frame.index('    r = vk.vkEndCommandBuffer(cb);', start)
        end = frame[stop:frame.index('    VkPipelineStageFlags st', stop)]
        self.run_slot(r"""#include <vulkan/vulkan_core.h>
#include <assert.h>
#include <stdbool.h>
#include <string.h>
static struct { VkCommandBuffer cb; int wait; } g_slot[1];
static VkCommandBuffer g_cb, draw_cb;
static int g_rc_rec, lost, submits, stamps, stops, parts;
static VkResult fail_begin, fail_end;
static uint64_t g_pool = 7, requested_pool;
static void vka_device_lost(const char *what) { (void)what; lost++; }
#define pn_vkb_slot_begin(...) fail_begin
#define vkEndCommandBuffer(cb) end_fn(cb)
static VkResult stop(VkCommandBuffer cb) { (void)cb; return fail_end; }
static struct { VkResult (*end_fn)(VkCommandBuffer); } vk = {stop};
static VkCommandBuffer pn_vkb_replay_begin(VkCommandBuffer cb, void (*lost_fn)(const char *)) {
    if (fail_begin == VK_ERROR_DEVICE_LOST) lost_fn("begin");
    return fail_begin ? VK_NULL_HANDLE : cb;
}
static VkCommandBuffer pn_vkb_part_begin(VkCommandBuffer cb, uint32_t q, void (*lost_fn)(const char *)) {
    (void)q;
    cb = pn_vkb_replay_begin(cb, lost_fn);
    if (cb) stamps++;
    return cb;
}
static VkCommandBuffer pn_vkb_replay_resume(VkCommandBuffer cb, uint64_t pool, void (*lost_fn)(const char *)) {
    requested_pool = pool;
    return pn_vkb_replay_begin(cb, lost_fn);
}
static struct { struct { VkCommandBuffer cb; } fr[1]; } F;
static void replay(void) {
    int k = 0;
""" + replay + r"""
}
#define vka_draw_cb_switch(cb) (draw_cb = (cb))
""" + part_begin + r"""
#define gate_take() 0
#define vka_enc_part(...) 0
#define part_submit(pa) ((void)(pa))
#define vka_enc_stop() (stops++)
#define vka_queue_idle() 1
#define SLOT_IDLE 2
#define pn_vkb_work_ends(...) ((void)0)
#define vka_qtrace(...) ((void)0)
#define vka_gbar_cb(cb) ((void)(cb))
#define vka_gp_part(cb) (parts++)
static void chunk(VkCommandBuffer next) {
    unsigned k = 0;
""" + chunk + r"""
}
static int resume(VkResult r) {
""" + resume + r"""
    return 1;
}
static int generate(void) {
    int k = 0;
""" + begin + end + r"""
    submits++;
complete:
    return !r;
}
int main(void) {
    g_slot[0].cb = (VkCommandBuffer)(uintptr_t)1;
    g_cb = g_slot[0].cb;
    fail_begin = VK_ERROR_DEVICE_LOST;
    replay(); assert(!g_cb && !g_rc_rec && lost == 1);
    fail_begin = VK_ERROR_OUT_OF_HOST_MEMORY;
    replay(); assert(!g_cb && !g_rc_rec && lost == 1);
    draw_cb = g_cb = g_slot[0].cb;
    assert(!resume(VK_TIMEOUT) && requested_pool == g_pool && !g_cb && !draw_cb && lost == 1);
    draw_cb = g_cb = g_slot[0].cb;
    fail_begin = VK_ERROR_DEVICE_LOST;
    assert(!resume(VK_SUCCESS) && !requested_pool && !g_cb && !draw_cb && lost == 2);
    fail_begin = VK_ERROR_OUT_OF_HOST_MEMORY;
    assert(!generate() && !submits);
    fail_begin = VK_SUCCESS; fail_end = VK_ERROR_OUT_OF_HOST_MEMORY;
    replay(); assert(g_cb == g_slot[0].cb && g_rc_rec);
    assert(resume(VK_SUCCESS) && g_cb == g_slot[0].cb && lost == 2);
    assert(!generate() && !submits);
    fail_end = VK_SUCCESS;
    assert(generate() && submits == 1);
    VkCommandBuffer next = (VkCommandBuffer)(uintptr_t)2;
    draw_cb = g_cb;
    fail_begin = VK_ERROR_OUT_OF_HOST_MEMORY;
    chunk(next); assert(!g_cb && !draw_cb && !stamps && !parts && stops == 1 && lost == 2);
    draw_cb = g_cb = g_slot[0].cb;
    fail_begin = VK_ERROR_DEVICE_LOST;
    chunk(next); assert(!g_cb && !draw_cb && !stamps && !parts && stops == 2 && lost == 3);
    draw_cb = g_cb = g_slot[0].cb;
    fail_begin = VK_SUCCESS;
    chunk(next); assert(g_cb == next && draw_cb == next && stamps == 1 && parts == 1 && stops == 2);
}
""")


if __name__ == '__main__':
    unittest.main()
