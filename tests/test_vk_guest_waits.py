"""Run direct Vulkan's proxy acquire and present paths with a fake clock and WSI."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


def harness():
    source = (ROOT / "engine/gfx/vk_android/vka_guest.c").read_text(encoding="utf-8")

    def function(signature):
        start = source.index(signature)
        return source[start:source.index("\n}", start) + 2]

    types = source[source.index("enum { GMAX"):source.index("static GSurf *surfaces")]
    code = "\n".join(function(signature) for signature in (
        "static uint64_t wait_slice(", "static VkResult copy_ready(", "static VkResult swap_drop_real(",
        "static VkResult surf_window(", "static VkResult swap_window(", "static void swap_free(",
        "static VkResult real_acquire(", "static void wait_window(", "static VkResult acquire_image(",
        "static VkResult guest_vkAcquireNextImageKHR(", "static VkResult copy_submit(",
        "static VkResult guest_vkQueuePresentKHR("))
    code += "\n" + source[source.index("#define SURFACE_QUERY"):source.index("#undef SURFACE_QUERY")]
    return PROBE.replace("GUEST_TYPES", types).replace("GUEST_CODE", code)


class GuestWaits(unittest.TestCase):
    def test_proxy_waits(self):
        compiler = ["cc"] if shutil.which("cc") else ["zig", "cc"]
        if not shutil.which(compiler[0]):
            self.skipTest("requires a native C compiler")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "probe.c"
            path.write_text(harness(), encoding="utf-8")
            exe = Path(tmp) / "probe.exe"
            headers = ROOT / "third_party/vulkan-headers/include"
            subprocess.run(compiler + ["-std=c11", "-I", str(headers), str(path), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True, timeout=10)


PROBE = r"""
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#define VK_USE_64_BIT_PTR_DEFINES 0
#include <vulkan/vulkan_core.h>
GUEST_TYPES

static GSurf surface = {.epoch = 1, .real = 1};
static GSwap state = {.surf = &surface, .epoch = 1, .generation = 1, .real = 1, .n = 2,
                      .nreal = 2, .pool = 1, .acq = {88, 89}, .busy = {1}};
static int locked, wsi, acquires, destroyed, submits, resets, fences, fail_alloc;
static uint64_t elapsed, ready_at, budget, setup;
static VkResult wait_error, end_error, fence_error, present_result, idle_result;
static int idle_calls, freed_fences;
static GSurf *surf_of(VkSurfaceKHR h) { return h == 1 ? &surface : NULL; }
static int queries, missing, waits_done, replace_window;
static uint64_t epoch = 1;
static VkResult query(VkSurfaceKHR h) {
    assert(locked && wsi && h == surface.real && surface.epoch == epoch);
    queries++;
    return VK_SUCCESS;
}
#define real_vkGetPhysicalDeviceSurfaceSupportKHR(d,q,h,out) query(h)
#define real_vkGetPhysicalDeviceSurfaceCapabilitiesKHR(d,h,out) query(h)
#define real_vkGetPhysicalDeviceSurfaceFormatsKHR(d,h,n,out) query(h)
#define real_vkGetPhysicalDeviceSurfacePresentModesKHR(d,h,n,out) query(h)
static int close_on_acquire, wakeups;
static GSwap *draining;
static void finish_acquire(void) {
    assert(locked && !wsi && draining && draining->closing && draining->users == 1);
    draining->users--;
    draining = NULL;
}
static GSwap *swap_of(VkSwapchainKHR h) { return state.closing ? NULL : &state; }
static uint64_t now_ns(void) { return elapsed; }
static uint64_t now_epoch(void) { return epoch; }
static void pause_ns(struct timespec *t) {
    assert(!locked && !wsi && t->tv_nsec > 0);
    elapsed += t->tv_nsec;
}
#define nanosleep(t,u) pause_ns(t)
#define pthread_mutex_t int
#define PTHREAD_MUTEX_INITIALIZER 0
#define pthread_cond_wait(c,m) finish_acquire()
#define pthread_cond_broadcast(c) do { assert(locked); wakeups++; } while (0)
#define pthread_mutex_lock(m) assert(!locked++)
#define pthread_mutex_unlock(m) assert(locked-- == 1)
#define VLOG(...)
#define VRED(...)
#define FP_IN
#define FP_OUT
typedef int ANativeWindow;
static ANativeWindow *vka_guest_begin_wsi(uint64_t epoch) { assert(!wsi++); return &wsi; }
static void vka_guest_end_wsi(void) { assert(wsi-- == 1); }
static GSwap *swaps = &state;
static ANativeWindow *vka_guest_acquire_window(uint64_t *e) {
    if (missing) return NULL;
    elapsed += setup;
    *e = epoch;
    return vka_guest_begin_wsi(*e);
}
#define ANativeWindow_release(w)
#define real_vkDestroySurfaceKHR(...) assert(locked && wsi && !state.real)
typedef VkResult (*PFN_vkCreateAndroidSurfaceKHR)(VkInstance, void *, void *, VkSurfaceKHR *);
typedef struct { int sType; ANativeWindow *window; } VkAndroidSurfaceCreateInfoKHR;
static VkResult make_surface(VkInstance inst, void *info, void *alloc, VkSurfaceKHR *out) {
    assert(locked && wsi);
    *out = epoch;
    return VK_SUCCESS;
}
#define gipa(...) make_surface
static VkPhysicalDevice last_physical;
static VkResult real_vkCreateSwapchainKHR(VkDevice d, const VkSwapchainCreateInfoKHR *ci,
                                         void *alloc, VkSwapchainKHR *out) {
    assert(locked && wsi && ci->surface == surface.real);
    *out = 1;
    return VK_SUCCESS;
}
#define real_vkGetSwapchainImagesKHR(d,h,n,out) (*(n) = 2)
static VkResult real_vkAcquireNextImageKHR(VkDevice d, VkSwapchainKHR h, uint64_t ns,
                                          VkSemaphore sem, VkFence f, uint32_t *idx) {
    assert(!locked && wsi && state.users);
    if (close_on_acquire) state.closing = 1;
    acquires++;
    budget = ns;
    *idx = 1;
    return VK_SUCCESS;
}
static VkResult fp_vkWaitForFences(VkDevice d, uint32_t n, VkFence *f, VkBool32 all, uint64_t ns) {
    if (ns) {
        assert(!locked && !wsi);
        if (ns == UINT64_MAX) return wait_error;
        assert(ns <= 16000000);
        assert((f == &state.done[0] && state.waiters[0]) || (f == &state.done[1] && state.waiters[1]));
        waits_done++;
        if (replace_window) {
            ++epoch;
            replace_window = 0;
        }
        if (!wait_error && ready_at > elapsed)
            elapsed += ready_at - elapsed < ns ? ready_at - elapsed : ns;
    } else assert(locked);
    return wait_error ? wait_error : elapsed >= ready_at ? VK_SUCCESS : VK_TIMEOUT;
}
static VkResult fp_vkQueueWaitIdle(VkQueue q) {
    assert(!locked && !wsi);
    idle_calls++;
    return idle_result;
}
#define px_vkDestroySemaphore(...) abort()
#define px_vkDestroyFence(...) freed_fences++
#define px_vkDestroyImage(...) abort()
#define px_vkFreeMemory(...) abort()
#define real_vkDestroySwapchainKHR(...) destroyed++
#define px_vkGetPhysicalDeviceQueueFamilyProperties(...) abort()
#define px_vkCreateCommandPool(...) VK_ERROR_INITIALIZATION_FAILED
#define px_vkAllocateCommandBuffers(...) VK_ERROR_INITIALIZATION_FAILED
#define px_vkDestroyCommandPool(...) abort()
static struct { VkQueue q; uint32_t family; } queues[1];
#define atomic_load(x) 0
#define px_vkResetCommandBuffer(...) (resets++, VK_SUCCESS)
#define px_vkBeginCommandBuffer(...) VK_SUCCESS
#define barrier(...)
#define px_vkCmdCopyImage(...)
#define px_vkEndCommandBuffer(...) end_error
#define px_vkResetFences(...) (fences++, fence_error)
#define px_vkCreateSemaphore(...) VK_SUCCESS
#define dm_fps_lock_tick()
#define dm_vi_layer_crop(...)
typedef int PnVkbGuestCrop;
static int crop_applied, last_crop;
#define pn_vkb_guest_crop(...) 0
#define pn_vkb_guest_crop_set(...) 0
#define real_vkQueuePresentKHR(...) present_result
#define vka_fps_note(...)
#define guest_frame_times(...)
#define dm_guest_frame_tick()
static void (*peanuts_tick)(void);
#define malloc(n) (fail_alloc ? NULL : malloc(n))
static VkResult fp_vkQueueSubmit(VkQueue q, uint32_t n, const VkSubmitInfo *info, VkFence f) {
    assert(n == 1 && info->waitSemaphoreCount == 18);
    for (int k = 0; k < 17; ++k) {
        assert(info->pWaitSemaphores[k] == k + 1);
        assert(info->pWaitDstStageMask[k] == VK_PIPELINE_STAGE_ALL_COMMANDS_BIT);
    }
    assert(info->pWaitSemaphores[17] == 88);
    assert(info->pWaitDstStageMask[17] == VK_PIPELINE_STAGE_TRANSFER_BIT);
    submits++;
    return VK_SUCCESS;
}
GUEST_CODE

int main(void) {
    uint32_t image = 42;
    ready_at = 100000;
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 0, 2, 0, &image) == VK_NOT_READY);
    assert(!elapsed && !acquires && state.busy[0]);
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 5000, 2, 0, &image) == VK_TIMEOUT);
    assert(elapsed == 5000 && waits_done == 1 && !acquires && !state.turn && image == 42);
    setup = 20;
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 250000, 2, 0, &image) == VK_SUCCESS);
    assert(acquires == 1 && budget == 154980 && waits_done == 2 && !image && !state.busy[0]);
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 10, 2, 0, &image) == VK_TIMEOUT);
    assert(acquires == 1 && state.turn == 1);
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 0, 2, 0, &image) == VK_SUCCESS);
    assert(acquires == 2 && !budget && image == 1);
    setup = 0;

    VkSemaphore waits[17];
    for (int k = 0; k < 17; ++k) waits[k] = k + 1;
    VkSwapchainKHR swap = 1;
    VkResult result;
    image = 0;
    VkPresentInfoKHR info = {.swapchainCount = 1, .pSwapchains = &swap, .pImageIndices = &image,
                             .pResults = &result, .waitSemaphoreCount = 17, .pWaitSemaphores = waits};
    state.busy[0] = 1;
    wait_error = VK_ERROR_DEVICE_LOST;
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 100, 2, 0, &image) == wait_error);
    pthread_mutex_lock(NULL);
    assert(swap_drop_real(&state) == wait_error && state.real && !state.epoch);
    assert(state.busy[0] && !destroyed && !resets && !fences && !submits);
    pthread_mutex_unlock(NULL);
    // The next proxy is ready but replacing this window still needs the other copy.
    state.busy[0] = 0;
    state.busy[1] = 1;
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 100, 2, 0, &image) == wait_error);
    assert(guest_vkQueuePresentKHR(NULL, &info) == wait_error && result == wait_error);
    assert(!destroyed && state.busy[1] && acquires == 2 && !wsi && !locked);
    pthread_mutex_lock(NULL);
    wait_error = VK_SUCCESS;
    assert(swap_drop_real(&state) == VK_SUCCESS && destroyed == 1 && !state.busy[0]);
    pthread_mutex_unlock(NULL);

    fail_alloc = 1;
    assert(guest_vkQueuePresentKHR(NULL, &info) == VK_ERROR_OUT_OF_HOST_MEMORY);
    fail_alloc = 0;
    info.waitSemaphoreCount = UINT32_MAX;
    assert(guest_vkQueuePresentKHR(NULL, &info) == VK_ERROR_OUT_OF_HOST_MEMORY);
    assert(acquires == 2 && !resets && !submits);
    info.waitSemaphoreCount = 17;
    assert(guest_vkQueuePresentKHR(NULL, &info) == VK_SUCCESS && result == VK_SUCCESS);
    assert(acquires == 3 && submits == 1 && state.busy[0]);

    // Present consumes the acquisition. A second present must not poll or reset its live fence,
    // acquire a replacement Android image, or use the old index even after the copy completes.
    ready_at = elapsed + 100;
    assert(guest_vkQueuePresentKHR(NULL, &info) == VK_ERROR_VALIDATION_FAILED_EXT);
    assert(result == VK_ERROR_VALIDATION_FAILED_EXT && state.busy[0] && resets == 1 && fences == 1);
    elapsed = ready_at;
    pthread_mutex_lock(NULL);
    assert(copy_ready(&state, 0, 0) == VK_SUCCESS && !state.busy[0]);
    pthread_mutex_unlock(NULL);
    state.epoch = 0;
    assert(guest_vkQueuePresentKHR(NULL, &info) == VK_ERROR_VALIDATION_FAILED_EXT);
    assert(acquires == 3 && submits == 1 && !locked && !wsi);
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 100, 2, 0, &image) == VK_SUCCESS && !image);

    // Image 1 was acquired on the previous swapchain. Android reused both the same
    // window epoch and the handle, but that old index still needs a fresh acquire.
    assert(state.epoch == epoch && state.real == 1 && state.acquired[1] != state.generation);
    image = 1;
    end_error = VK_ERROR_OUT_OF_DEVICE_MEMORY;
    assert(guest_vkQueuePresentKHR(NULL, &info) == end_error && acquires == 5 && fences == 1);
    image = 0;
    assert(guest_vkQueuePresentKHR(NULL, &info) == end_error && fences == 1);
    assert(acquires == 5);
    end_error = VK_SUCCESS;
    fence_error = VK_ERROR_DEVICE_LOST;
    assert(guest_vkQueuePresentKHR(NULL, &info) == fence_error && fences == 2);
    assert(submits == 1 && !state.busy[0] && !locked && !wsi);

    // An out-of-date present retires its real swapchain while the submitted copy still runs.
    fence_error = VK_SUCCESS;
    present_result = VK_ERROR_OUT_OF_DATE_KHR;
    state.epoch = state.acq_at = 0;
    ready_at = elapsed + 17000000;
    assert(guest_vkQueuePresentKHR(NULL, &info) == VK_SUCCESS && result == VK_SUCCESS);
    assert(submits == 2 && state.busy[0] && state.real && !state.epoch);
    VkSurfaceCapabilitiesKHR caps = {.minImageCount = 4};
    waits_done = 0;
    assert(guest_vkGetPhysicalDeviceSurfaceCapabilitiesKHR(NULL, 1, &caps) == VK_SUCCESS);
    assert(caps.minImageCount == 3 && queries == 1 && waits_done == 2);
    assert(!state.busy[0] && !state.real && !state.waiters[0] && !locked && !wsi);

    // Retire oldSwapchain with a busy second proxy. Creation and zero-time acquire never block.
    state.real = state.busy[1] = 1;
    ready_at = elapsed + 42;
    int before = destroyed;
    pthread_mutex_lock(NULL);
    assert(swap_drop_real(&state) == VK_TIMEOUT);
    assert(swap_window(&state, 0, 0) == VK_TIMEOUT);
    pthread_mutex_unlock(NULL);
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 0, 2, 0, &image) == VK_NOT_READY);
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 10, 2, 0, &image) == VK_TIMEOUT);
    assert(elapsed == ready_at - 32 && destroyed == before && state.busy[1] && waits_done == 3);
    replace_window = 1;
    assert(guest_vkGetPhysicalDeviceSurfaceFormatsKHR(NULL, 1, NULL, NULL) == VK_SUCCESS);
    assert(elapsed == ready_at && queries == 2 && destroyed == before + 1 && !locked && !wsi);
    assert(surface.real == 2 && !state.waiters[1] && !state.busy[1]);
    missing = 1;
    assert(guest_vkGetPhysicalDeviceSurfacePresentModesKHR(NULL, 1, NULL, NULL) == VK_ERROR_SURFACE_LOST_KHR);
    assert(queries == 2 && !locked && !wsi);

    // Destruction unlinks the swapchain during an unlocked Android acquire. Never hand
    // out its index or submit a copy after losing the handle.
    missing = 0;
    close_on_acquire = 1;
    wakeups = 0;
    image = 42;
    assert(guest_vkAcquireNextImageKHR(NULL, 1, 100, 2, 0, &image) == VK_ERROR_SURFACE_LOST_KHR);
    assert(state.closing && !state.users && wakeups == 1 && image == 42 && !locked && !wsi);
    state.closing = 0;
    image = 1;
    assert(guest_vkQueuePresentKHR(NULL, &info) == VK_ERROR_SURFACE_LOST_KHR);
    assert(state.closing && !state.users && wakeups == 2 && submits == 2 && !locked && !wsi);

    // Teardown must retain a busy fence if both waits fail, then release it on queue idle.
    GSwap *retired = calloc(1, sizeof *retired);
    retired->n = retired->real = retired->busy[0] = retired->done[0] = 1;
    retired->users = 1;
    draining = retired;
    wait_error = idle_result = VK_ERROR_OUT_OF_HOST_MEMORY;
    pthread_mutex_lock(NULL);
    swap_free(retired);
    assert(!draining && locked && idle_calls == 1 && !freed_fences && retired->real && retired->busy[0]);
    idle_result = VK_SUCCESS;
    swap_free(retired);
    assert(locked && idle_calls == 2 && freed_fences == 1);
    pthread_mutex_unlock(NULL);
}
"""
