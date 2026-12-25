// The present: the launcher's ANativeWindow (nxhost_set_window) → VkSurfaceKHR → a FIFO swapchain, and a present thread that blits the game's window texture into it.
// The game's QueuePresentTexture only enqueues (gpb_present returns a ticket); AcquireTexture waits for the ticket of the image it hands out (gpb_present_wait).
// The blit keeps the texture's bytes as they are (8-bit sRGB textures are stored as UNORM, vka_tex.c) into an R8G8B8A8_UNORM swapchain,
// letterboxed to the window (or stretched over it: DM_VK_STRETCH, pn_scheduler.h), flipped when the window origin is lower left. Pre-rotation: when the surface's currentTransform is a rotation (a phone held in landscape whose panel
// is portrait), the swapchain takes it as its preTransform and the panel's own orientation, and a small draw (vka_present_rot.h) copies the picture rotated, so the compositor
// shows the image as it is instead of rotating every frame; a change of rotation (the phone turned over) recreates the swapchain. DM_VK_PRETRANSFORM=0 leaves the rotation to
// the compositor. Pacing: FIFO, and with VK_GOOGLE_display_timing each image is shown for at least its present period (a 30 fps game on a 60 Hz panel, a 60 fps game on a
// 120 Hz one); the window also gets the game's frame rate (ANativeWindow_setFrameRate), so the system may run the panel at it. The same extension gives the presented times
// nvn_present.c's frame statistics read (gpb_presented_time)
#include "vka.h"
#include "vka_hal.h"
#include "../../include/pn_scheduler.h"   // the panel's refresh grid, the acquire and wait policy, the picture's rectangle, DM_VK_LATENCY
#include "../../include/pn_vk_backend.h"
#include <stdio.h>
#include "vk_android.h"
#include "../nvn/nvn_gpu.h"
#include "vka_present_rot.h"
#if __has_include("game_profile.h")
#include "game_profile.h"
#endif
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"

static inline float pres_live_f32(PN_ATOMIC(uint32_t) *bits_field, float def) {
    uint32_t bits = atomic_load_explicit(bits_field, memory_order_acquire);
    float f = def;
    memcpy(&f, &bits, sizeof f);
    return f;
}
#define PRES_LIVE_BOOL(field, def) \
    ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? (atomic_load_explicit(&l_->field, memory_order_acquire) ? 1 : 0) : (def); })
#else
#define PRES_LIVE_BOOL(field, def) (def)
#endif
#include <android/native_window.h>
#include <dlfcn.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

__attribute__((weak)) void dm_guest_frame_tick(void) {}   // nvn_present.c's present calls it; the host's is in hle_os.c
__attribute__((weak)) void peanuts_tick(void);   // absent in a build without engine/peanuts
__attribute__((weak)) int peanuts_ovl_corner(int slot, int dflt);   // the stats block's corner chosen in the launcher (engine/peanuts/peanuts_graph.c); absent in a build without engine/peanuts

// ---------- The window ----------
#include "vka_guest_wsi.h"  // the guest swapchain may reference the window without an NVN present thread.
static guest_window_state g_guest_window;
static pthread_mutex_t g_pmu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_pcv = PTHREAD_COND_INITIALIZER;
static ANativeWindow *g_win_new; static uint64_t g_win_gen, g_win_ack;   // set by nxhost_set_window; the present thread takes it and acknowledges the generation
static int g_thread_up;
// Display.getPresentationDeadlineNanos(), updated by the game window on the UI thread.
static _Atomic uint64_t g_presentation_deadline;
void nxhost_presentation_deadline_set(uint64_t ns) { atomic_store_explicit(&g_presentation_deadline, ns, memory_order_relaxed); }
static void *selftest_main(void *arg);
void nxhost_set_window(ANativeWindow *w) {
    static int first = 1;
    if (w) ANativeWindow_acquire(w);
    // No vka_init() here: this runs on the launcher's UI thread (Native.start, surfaceCreated), and creating the device inside the driver can take over 10 s
    // (issue 251: Exynos Xclipse RADV, ioctl in vkCreateDevice), which Android reports as an ANR. The host thread's first Vulkan call makes the device; the present
    // thread starts with it and takes the window from g_win_new (window_take), so a window that came first waits there.
    pthread_mutex_lock(&g_pmu);
    if (w != g_win_new) {  // never submit against a replaced guest window.
        guest_window_invalidate(&g_guest_window);
        while (g_guest_window.users) pthread_cond_wait(&g_pcv, &g_pmu);
        g_guest_window.available = w != NULL;
    }
    if (g_win_new) ANativeWindow_release(g_win_new);   // never taken by the present thread
    g_win_new = w; uint64_t gen = ++g_win_gen;
    pthread_cond_broadcast(&g_pcv);
    if (!w && g_thread_up) {   // surfaceDestroyed: the swapchain must be gone before the launcher returns
        struct timespec dl; clock_gettime(CLOCK_REALTIME, &dl); dl.tv_sec += 2;
        while (g_win_ack < gen) if (pthread_cond_timedwait(&g_pcv, &g_pmu, &dl)) { VRED("the present thread did not let the window go within 2 s"); break; }
    }
    pthread_mutex_unlock(&g_pmu);
    VLOG("window %p%s", (void *)w, w ? "" : " (none: presents are dropped)");
    int st_frames = 0;
    if (first && w) st_frames = vka_rt_selftest_frames();
    if (first && w && st_frames > 0) { first = 0; pthread_t th; if (!pthread_create(&th, NULL, selftest_main, (void *)(intptr_t)st_frames)) pthread_detach(th); }
    if (w) first = 0;
}

// guest WSI borrows the window only while NVN does not own presentation.
ANativeWindow *vka_guest_acquire_window(uint64_t *epoch) {
    pthread_mutex_lock(&g_pmu);
    *epoch = g_guest_window.epoch;
    ANativeWindow *w = !g_thread_up && g_win_new && guest_window_enter(&g_guest_window, *epoch) ? g_win_new : NULL;
    if (w) ANativeWindow_acquire(w);
    pthread_mutex_unlock(&g_pmu);
    return w;
}

ANativeWindow *vka_guest_begin_wsi(uint64_t epoch) {
    pthread_mutex_lock(&g_pmu);
    ANativeWindow *w = !g_thread_up && guest_window_enter(&g_guest_window, epoch) ? g_win_new : NULL;
    pthread_mutex_unlock(&g_pmu);
    return w;
}

void vka_guest_end_wsi(void) {
    pthread_mutex_lock(&g_pmu);
    if (!--g_guest_window.users && !g_guest_window.available) pthread_cond_broadcast(&g_pcv);
    pthread_mutex_unlock(&g_pmu);
}

// ---------- Swapchain ----------
enum { NFRAME = 3, MAXIMG = 8, PQ = 8, PRING = 512 };
static ANativeWindow *g_win; static VkSurfaceKHR g_surf; static VkSwapchainKHR g_swap; static VkFormat g_swap_fmt; static int g_swap_mailbox; static VkExtent2D g_ext;
static VkImage g_simg[MAXIMG]; static VkSemaphore g_sdone[MAXIMG]; static uint32_t g_nimg;
static struct { VkCommandBuffer cb; VkFence fence; VkSemaphore acq; vka_img *held; int submitted; VkFence acqf; bool acqf_taken; } g_fr[NFRAME];   // acqf: acq_fence
static VkCommandPool g_ppool; static unsigned g_fi;
static uint64_t g_refresh_ns, g_drawable_ns;
static PnPresentClock g_clock;   // the panel's grid and the chains of desired times on it (present thread)
static uint64_t g_fg_acq_ns, g_fg_gpu_ns;   // present-thread only: swapchain acquire and game GPU-fence waits over one game frame
static int g_recreate;
static int g_acq_to;   // acquires that timed out in a row (pn_scheduler.h)
static struct { uint64_t n; double t; } g_pres[PRING];
static VkSurfaceTransformFlagBitsKHR g_pre = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;   // the swapchain's preTransform
static VkImageView g_sview[MAXIMG];   // the swapchain images as colour attachments (pre-rotation, FSR, the overlay)
static int g_sview_fsr;   // this swapchain made its views for FSR: a missing view then failed, and a new swapchain would not have it either
static int g_fps_set; static unsigned g_refresh_n;
static _Atomic int g_place_x = 5000, g_place_y = 5000;   // nxhost_picture_place, in 1/10000 of the free space
void nxhost_picture_place(float x, float y) {
    x = x < 0 ? 0 : x > 1 ? 1 : x; y = y < 0 ? 0 : y > 1 ? 1 : y;
    g_place_x = (int)(x * 10000 + 0.5f); g_place_y = (int)(y * 10000 + 0.5f);
}

// ---------- What is drawn into the swapchain image: rt-vk-backend's present (passes.rs, overlay.rs) ----------
// The rotated copy, FSR 1, SGSR 1, the CRT look and the launcher's overlay, each made at its first use. Here: which of them a frame takes
static PnVkbPresent *g_vkp;   // (present thread)
_Static_assert(NFRAME == PN_VKB_PRESENT_SLOTS, "its objects are there once for each frame in flight");
static uint64_t sampled_view(void *im, int32_t fmt, bool swap_rb) {
    static const VkComponentMapping swz_rb = {.r = VK_COMPONENT_SWIZZLE_B, .g = VK_COMPONENT_SWIZZLE_G, .b = VK_COMPONENT_SWIZZLE_R, .a = VK_COMPONENT_SWIZZLE_A};
    return (uint64_t)vka_view(im, (VkFormat)fmt, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1, swap_rb ? &swz_rb : NULL);
}
static void drawing_init(void) {
    const PnVkbPresentHost host = {
        .get_proc = (PnVkbFn (*)(void *, const char *))vk.vkGetDeviceProcAddr,
        .create_graphics_pipelines = (PnVkbFn)vk.vkCreateGraphicsPipelines,
        .begin_rendering = (PnVkbFn)vk.vkCmdBeginRendering,
        .end_rendering = (PnVkbFn)vk.vkCmdEndRendering,
        .view = sampled_view,
        .corner = peanuts_ovl_corner,
        .turn_vertex = vka_rot_vert,
        .turn_vertex_size = sizeof vka_rot_vert,
        .turn_fragment = vka_rot_frag,
        .turn_fragment_size = sizeof vka_rot_frag,
    };
    g_vkp = pn_vkb_present_new(&host);
}
static int rot_rotates(VkSurfaceTransformFlagBitsKHR t) { return t == VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR || t == VK_SURFACE_TRANSFORM_ROTATE_180_BIT_KHR || t == VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR; }
static int rot_quarter(VkSurfaceTransformFlagBitsKHR t) { return t == VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR || t == VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR; }
static int stretch_wanted(void) { return PRES_LIVE_BOOL(picture_stretch, 0); }   // Game settings › Display: Stretch to screen
static int picture_size(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *live = vka_rt_live();
    int pct = live ? (int)atomic_load_explicit(&live->picture_size_pct, memory_order_acquire) : 100;
    return pn_sched_fit_size(pct);
#else
    return pn_sched_fit_size(100);
#endif
}   // the in-game panel's Picture size, % of the fitted (or stretched) size
static int rot_wanted(void) { return PRES_LIVE_BOOL(pretransform, 1); }   // live: a change makes a new swapchain (present_one)
static int present_nearest(void) { return PRES_LIVE_BOOL(present_nearest, 0); }
static int present_trace_on(void) { return PRES_LIVE_BOOL(present_trace, 0); }
static int present_grid_on(void) { return PRES_LIVE_BOOL(present_grid, 1); }
static int pace_panel_on(void) { return PRES_LIVE_BOOL(pace_panel, 1); }
// The window texture's own format, for the views the present samples it through and the screenshot. Textures of one memory and shape share one image
// (vka_tex.c same_shape): Fire Emblem Fortune's Weave's 3840x2160 RGBA8 sRGB window textures lie over its A2B10G10R10 target and share that image, made in VkFormat 64 with RGBA8 in its format list.
// The game draws its frame through an RGBA8 view, so the image's own format reads RGBA8 bits as 10:10:10:2 (black as blue, the rest posterised). The present takes the
// window texture's format when the image's list has it; Present thread only
static VkFormat g_pfmt;
int vka_swap_rb(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *live = vka_rt_live();
    int swap = live ? atomic_load_explicit(&live->swap_rb, memory_order_acquire) : -1;
    if (swap >= 0) return swap;
#endif
#if defined(DM_GAME_SWAP_RB)
    return DM_GAME_SWAP_RB;
#else
    return 0;
#endif
}
// DM_VK_PRESENT_SGSR and DM_VK_FSR replace the blit, or the rotated copy, when the picture is scaled up; DM_VK_CRT replaces every other scaling. All are live
static int sgsr_wanted(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *live = vka_rt_live();
    return live && atomic_load_explicit(&live->present_sgsr, memory_order_acquire) ? 1 : 0;
#else
    return 0;
#endif
}
static int fsr_wanted(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *live = vka_rt_live();
    int fsr = live && atomic_load_explicit(&live->fsr_enabled, memory_order_acquire) ? 1 : 0;
    return fsr || (pn_vkb_present_sgsr_failed(g_vkp) && sgsr_wanted());
#else
    return 0;
#endif
}
static int crt_mode(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *live = vka_rt_live();
    uint32_t m = live ? atomic_load_explicit(&live->crt_mode, memory_order_acquire) : 0u;
    return m >= 1u && m <= 5u ? (int)m : 0;
#else
    return 0;
#endif
}
// The launcher's overlay (nxhost_overlay_set): drawn into the game's own images. DM_VK_OVERLAY=0 (live) leaves it to the launcher's views
static int ovl_wanted(void) { return PRES_LIVE_BOOL(overlay_visible, 1); }
int nxhost_overlay_set(int slot, const void *px, int w, int h, int stride) { return pn_vkb_present_overlay_set(slot, px, w, h, stride) && ovl_wanted(); }
int nxhost_overlay_state(void) { return ovl_wanted() ? pn_vkb_present_overlay_state() : -1; }

static VkBool32 g_pq_ok;   // the surface takes presents from V.pq too
static int g_pq_sc;   // this swapchain was made for them: one for frame generation. Images both families use may cost a driver its compression
static int pq_wanted(void) { return g_pq_ok && nxhost_framegen_enabled() && PRES_LIVE_BOOL(present_queue, 1); }
static void swap_idle(void) { if (vka_queue_idle() && V.pq) vk.vkQueueWaitIdle(V.pq); }   // nothing uses the swapchain's images or semaphores any more
static void swap_destroy(int surface_too) {
    if (!V.dev) return;
    swap_idle();
    if (surface_too) for (unsigned k = 0; k < NFRAME; k++) pn_vkb_present_fsr_free(g_vkp, k);   // the window is gone (the queue is idle); a new one makes them at its own size
    for (int i = 0; i < NFRAME; i++) if (g_fr[i].held) { vka_tex_drop(g_fr[i].held); g_fr[i].held = NULL; }
    for (uint32_t i = 0; i < g_nimg; i++) {
        vk.vkDestroySemaphore(V.dev, g_sdone[i], NULL); g_sdone[i] = VK_NULL_HANDLE;
        if (g_sview[i]) { vk.vkDestroyImageView(V.dev, g_sview[i], NULL); g_sview[i] = VK_NULL_HANDLE; }
    }
    g_nimg = 0;
    if (g_swap) vk.vkDestroySwapchainKHR(V.dev, g_swap, NULL);
    g_swap = VK_NULL_HANDLE;
    g_swap_mailbox = 0;
    if (surface_too && g_surf) { vk.vkDestroySurfaceKHR(V.inst, g_surf, NULL); g_surf = VK_NULL_HANDLE; }
}
static int swap_create(void) {
    VkSurfaceCapabilitiesKHR caps; VkResult r = vk.vkGetPhysicalDeviceSurfaceCapabilitiesKHR(V.pd, g_surf, &caps);
    if (r) { VRED("surface capabilities %d", r); return 0; }
    if (!g_vkp) drawing_init();
    uint32_t nf = 0; vk.vkGetPhysicalDeviceSurfaceFormatsKHR(V.pd, g_surf, &nf, NULL);
    VkSurfaceFormatKHR fs[64]; if (nf > 64) nf = 64; vk.vkGetPhysicalDeviceSurfaceFormatsKHR(V.pd, g_surf, &nf, fs);
    VkSurfaceFormatKHR pick = nf ? fs[0] : (VkSurfaceFormatKHR){VK_FORMAT_R8G8B8A8_UNORM, VK_COLOR_SPACE_SRGB_NONLINEAR_KHR};
    for (int pass = 0; pass < 2; pass++) for (uint32_t i = 0; i < nf; i++)
        if (fs[i].format == (pass ? VK_FORMAT_B8G8R8A8_UNORM : VK_FORMAT_R8G8B8A8_UNORM) && fs[i].colorSpace == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR) { pick = fs[i]; pass = 2; break; }
    int rot = caps.currentTransform & (VK_SURFACE_TRANSFORM_ROTATE_90_BIT_KHR | VK_SURFACE_TRANSFORM_ROTATE_270_BIT_KHR);
    VkExtent2D ext = caps.currentExtent;
    if (ext.width == UINT32_MAX) ext = (VkExtent2D){(uint32_t)ANativeWindow_getWidth(g_win), (uint32_t)ANativeWindow_getHeight(g_win)};
    VkSurfaceTransformFlagBitsKHR pre = caps.supportedTransforms & VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR ? VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR : caps.currentTransform;
    VkImageUsageFlags usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    // Pre-rotation: the surface's own rotation, when the swapchain can take it and the rotated copy is ready
    if (rot_rotates(caps.currentTransform) && (caps.supportedTransforms & caps.currentTransform) && (caps.supportedUsageFlags & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT)
        && rot_wanted() && pn_vkb_present_turned_ready(g_vkp, pick.format)) pre = caps.currentTransform;
    // The extent: the window's own size (the picture as the user sees it), turned for a quarter-turn preTransform. currentExtent is in the panel's orientation on phones but
    // already in the window's on the emulator (gfxstream), so the window's size decides, and currentExtent is only the fallback
    int ww = ANativeWindow_getWidth(g_win), wh = ANativeWindow_getHeight(g_win);
    if (ww > 0 && wh > 0) ext = rot_quarter(pre) ? (VkExtent2D){(uint32_t)wh, (uint32_t)ww} : (VkExtent2D){(uint32_t)ww, (uint32_t)wh};
    else if (rot && !rot_quarter(pre)) ext = (VkExtent2D){ext.height, ext.width};
    if (!ext.width || !ext.height) return 0;
    uint32_t n = caps.minImageCount < 3 ? 3 : caps.minImageCount; if (caps.maxImageCount && n > caps.maxImageCount) n = caps.maxImageCount; if (n > MAXIMG) n = MAXIMG;
    VkCompositeAlphaFlagBitsKHR ca = caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR ? VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR :
                                     caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR ? VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR : (VkCompositeAlphaFlagBitsKHR)(caps.supportedCompositeAlpha & -caps.supportedCompositeAlpha);
    int want_mb = 0, has_mb = 0;
    VkResult mr = VK_SUCCESS;
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    const struct PnEngineConfig *cfg = vka_rt_cfg();
    want_mb = cfg && cfg->present.mailbox;
#endif
    if (want_mb && vk.vkGetPhysicalDeviceSurfacePresentModesKHR) {
        uint32_t nm = 0;
        mr = vk.vkGetPhysicalDeviceSurfacePresentModesKHR(V.pd, g_surf, &nm, NULL);
        if (mr == VK_SUCCESS && nm > 0) {
            VkPresentModeKHR ms[16] = {0};
            if (nm > 16) nm = 16;
            mr = vk.vkGetPhysicalDeviceSurfacePresentModesKHR(V.pd, g_surf, &nm, ms);
            if (mr == VK_SUCCESS || mr == VK_INCOMPLETE) {
                for (uint32_t i = 0; i < nm; i++)
                    if (ms[i] == VK_PRESENT_MODE_MAILBOX_KHR) { has_mb = 1; break; }
            }
        }
    }
    VkPresentModeKHR mode = (VkPresentModeKHR)pn_sched_pick_present_mode(want_mb, has_mb);
    if (want_mb && mode != VK_PRESENT_MODE_MAILBOX_KHR)
        VLOG("present: DM_VK_MAILBOX %s (mr=%d); using FIFO",
             mr == VK_SUCCESS || mr == VK_INCOMPLETE ? "unsupported" : "query failed", mr);
    VkSwapchainKHR old = g_swap;
    g_pq_sc = pq_wanted();
    VkSwapchainCreateInfoKHR ci = {VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR, .surface = g_surf, .minImageCount = n, .imageFormat = pick.format, .imageColorSpace = pick.colorSpace,
        .imageExtent = ext, .imageArrayLayers = 1, .imageUsage = usage, .imageSharingMode = g_pq_sc && V.pqf != V.qf ? VK_SHARING_MODE_CONCURRENT : VK_SHARING_MODE_EXCLUSIVE,
        .queueFamilyIndexCount = g_pq_sc && V.pqf != V.qf ? 2 : 0, .pQueueFamilyIndices = (const uint32_t[]){V.qf, V.pqf},
        .preTransform = pre, .compositeAlpha = ca, .presentMode = mode, .clipped = VK_TRUE, .oldSwapchain = old};
    if (old) { swap_idle(); }
    VkSwapchainKHR sw; r = vk.vkCreateSwapchainKHR(V.dev, &ci, NULL, &sw);
    if (old) {
        for (uint32_t i = 0; i < g_nimg; i++) { vk.vkDestroySemaphore(V.dev, g_sdone[i], NULL); if (g_sview[i]) vk.vkDestroyImageView(V.dev, g_sview[i], NULL); g_sview[i] = VK_NULL_HANDLE; }
        g_nimg = 0; vk.vkDestroySwapchainKHR(V.dev, old, NULL); g_swap = VK_NULL_HANDLE;
    }
    if (r) { VRED("vkCreateSwapchainKHR %ux%u format %d: %d", ext.width, ext.height, pick.format, r); return 0; }
    g_swap = sw; g_swap_fmt = pick.format; g_ext = ext; g_pre = pre; g_sview_fsr = fsr_wanted();
    g_swap_mailbox = mode == VK_PRESENT_MODE_MAILBOX_KHR;
    g_nimg = MAXIMG; vk.vkGetSwapchainImagesKHR(V.dev, sw, &g_nimg, g_simg);
    VkSemaphoreCreateInfo sci = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    if (rot_rotates(pre) || vka_swap_rb()) pn_vkb_present_turned_ready(g_vkp, pick.format);
    for (uint32_t i = 0; i < g_nimg; i++) {
        vk.vkCreateSemaphore(V.dev, &sci, NULL, &g_sdone[i]);
        {   // the rotated copy, the FSR passes and the overlay draw into the swapchain image
            VkImageViewCreateInfo vi = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = g_simg[i], .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = pick.format, .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
            if ((r = vk.vkCreateImageView(V.dev, &vi, NULL, &g_sview[i]))) { VRED("swapchain image view %u: %d", i, r); g_sview[i] = VK_NULL_HANDLE; }
        }
    }
    g_refresh_ns = 0;
    if (V.display_timing && vk.vkGetRefreshCycleDurationGOOGLE) { VkRefreshCycleDurationGOOGLE rc; if (!vk.vkGetRefreshCycleDurationGOOGLE(V.dev, sw, &rc)) g_refresh_ns = rc.refreshDuration; }
    g_clock.last_desired = 0; g_recreate = 0;
    g_refresh_n = 0;
    VLOG("swapchain %ux%u, %u images, format %d, %s, transform %#x (surface %#x%s), refresh %.2f Hz%s%s", ext.width, ext.height, g_nimg, pick.format, g_swap_mailbox ? "MAILBOX" : "FIFO", pre, caps.currentTransform,
         rot_rotates(pre) ? ": pre-rotated" : rot_rotates(caps.currentTransform) ? ": the compositor rotates" : "", g_refresh_ns ? 1e9 / g_refresh_ns : 0.0,
         V.display_timing && !g_swap_mailbox ? ", display timing" : "", g_pq_sc ? ", a queue for presents alone (DM_VK_PRESENT_QUEUE)" : "");
    return 1;
}
static void window_take(void) {   // g_pmu held
    ANativeWindow *w = g_win_new; uint64_t gen = g_win_gen; g_win_new = NULL;
    pthread_mutex_unlock(&g_pmu);
    swap_destroy(1);
    if (g_win) ANativeWindow_release(g_win);
    g_win = w; g_fps_set = 0;
    if (w && V.has_android_surface) {
        VkAndroidSurfaceCreateInfoKHR si = {VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR, .window = w};
        VkResult r = vk.vkCreateAndroidSurfaceKHR(V.inst, &si, NULL, &g_surf); VkBool32 ok = VK_FALSE;
        if (!r) vk.vkGetPhysicalDeviceSurfaceSupportKHR(V.pd, V.qf, g_surf, &ok);
        g_pq_ok = VK_FALSE;
        if (ok && V.pq) vk.vkGetPhysicalDeviceSurfaceSupportKHR(V.pd, V.pqf, g_surf, &g_pq_ok);
        if (r || !ok) { VRED("surface on window %p: %d, present support %d", (void *)w, r, ok); if (!r) vk.vkDestroySurfaceKHR(V.inst, g_surf, NULL); g_surf = VK_NULL_HANDLE; }
        else swap_create();
    }
    pthread_mutex_lock(&g_pmu);
    g_win_ack = gen; pthread_cond_broadcast(&g_pcv);
}

// ---------- The present queue ----------
typedef struct { tex_t t; double period; int crop[4], has_crop; uint64_t ticket, fence; vka_img *src; double hold; vka_img *pin; } pq_item;   // pin: vka_present_fill;   // src, hold: a generated frame (vka_framegen.c)
static pq_item g_pq[PQ];
static uint64_t g_pq_in, g_pq_read, g_pq_done, g_pq_fill;   // tickets: reserved, taken by the present thread, shown; filled (a ticket is reserved by the game's present, filled when the replay reaches it: vka_worker.c)

// the panel's refresh grid from the actual present times (pn_scheduler.h). g_clock belongs to the present thread; the game's thread, the frame
// limiter and the vsync event read the period through g_panel_ns (vka_panel_tick below), and the statistics line reads the counters: atomics, no lock
static _Atomic uint64_t g_panel_ns, g_panel_seed;
static _Atomic uint32_t g_grid_timed, g_grid_late, g_grid_presents;
static void pres_note(uint64_t n, double t) { if (!n) return; g_pres[n % PRING].n = n; g_pres[n % PRING].t = t; }
static void timing_poll(void) {
    if (!V.display_timing || g_swap_mailbox || !g_swap || !vk.vkGetPastPresentationTimingGOOGLE) return;
    VkPastPresentationTimingGOOGLE pt[16]; uint32_t n = 16;
    if (vk.vkGetPastPresentationTimingGOOGLE(V.dev, g_swap, &n, pt) < 0) return;
    for (uint32_t i = 0; i < n; i++) pres_note(pt[i].presentID, pt[i].actualPresentTime / 1e9);
    if (PN_SCHED(pn_sched_latency_on(), 0)) for (uint32_t i = 0; i < n; i++) PN_SCHED(pn_sched_latency_shown(pt[i].presentID, pt[i].actualPresentTime, g_clock.panel.period), (void)0);
    // PEANUTS: raw driver feedback, correlated by present ID with the request below and SurfaceFlinger frame history. Disabled outside diagnosis.
    if (present_trace_on()) for (uint32_t i = 0; i < n; i++)
        VLOG("present trace shown id=%u desired=%llu actual=%llu earliest=%llu margin=%llu poll=%llu",
             pt[i].presentID, (unsigned long long)pt[i].desiredPresentTime, (unsigned long long)pt[i].actualPresentTime,
             (unsigned long long)pt[i].earliestPresentTime, (unsigned long long)pt[i].presentMargin, (unsigned long long)now_ns());
    // every actual present time (generated frames too) also feeds the estimate of the panel's refresh period and phase (pn_scheduler.h). When the estimate is
    // dropped (readings off the grid: the panel changed its mode on its own) the driver's refresh period is read again, as after a window frame rate change
    pn_sched_panel_seed(&g_clock.panel, g_refresh_ns);
    struct timespec pause = {0, 0};   // ends a display at half its rate (pn_sched_meter_shown)
    for (uint32_t i = 0; i < n; i++) pause.tv_nsec += (long)pn_sched_meter_shown(&g_clock.lead, pt[i].desiredPresentTime, pt[i].actualPresentTime, pt[i].earliestPresentTime, pt[i].presentMargin);
    if (pause.tv_nsec) VLOG("present: the display takes only every second image: the present thread pauses for %ld ms (pause %u in a row, DM_VK_FG_GRID)", pause.tv_nsec / 1000000, g_clock.lead.pauses);
    if (pause.tv_nsec) nanosleep(&pause, NULL);
    for (uint32_t i = 0; i < n; i++) if (pn_sched_panel_sample(&g_clock.panel, pt[i].actualPresentTime) && !g_refresh_n) g_refresh_n = 1;
    atomic_store_explicit(&g_panel_ns, g_clock.panel.period, memory_order_relaxed); atomic_store_explicit(&g_panel_seed, g_clock.panel.seed, memory_order_relaxed);
}

// VK_SUBOPTIMAL_KHR: recreate when the window has a new size, or the surface a new rotation that pre-rotation can follow (the phone turned over: ROTATE_90 ↔ ROTATE_270).
// Without pre-rotation, a rotation alone stays: Android reports every frame suboptimal then, and the compositor rotates
static void suboptimal(void) {
    if (!g_win || g_recreate) return;
    uint32_t ww = (uint32_t)ANativeWindow_getWidth(g_win), wh = (uint32_t)ANativeWindow_getHeight(g_win);
    uint32_t ew = rot_quarter(g_pre) ? g_ext.height : g_ext.width, eh = rot_quarter(g_pre) ? g_ext.width : g_ext.height;
    if ((ww != ew || wh != eh) && (ww != eh || wh != ew)) { g_recreate = 1; return; }
    if (pn_vkb_present_turned_failed(g_vkp) || !rot_wanted()) return;
    VkSurfaceCapabilitiesKHR caps;
    if (!vk.vkGetPhysicalDeviceSurfaceCapabilitiesKHR(V.pd, g_surf, &caps) && caps.currentTransform != g_pre && (rot_rotates(caps.currentTransform) || rot_rotates(g_pre))) {
        VLOG("surface rotation %#x → %#x: new swapchain", g_pre, caps.currentTransform);
        g_recreate = 1;
    }
}
// The game's frame rate as the window's (ANativeWindow_setFrameRate): a 60 fps game on a 120 Hz panel lets the system pick 60 Hz, or keep 120 Hz and show each frame twice;
// display timing holds each image for its period either way. The refresh period is read again after a change (the panel's rate may follow).
// The window's rate is the highest the game used in the last DM_VK_FRAME_RATE_HOLD ms (default 5000, live; 0 = follow every change): up at once, down only when the lower
// rate has held that long. Donkey Kong Bananza's controller switches its interval 1 <-> 2 every few seconds on the phone (60 <-> 30 fps); following each switch sent the
// Honor panel (LTPO) to 30 Hz and back: 24-46 changes to 30 Hz in a 3-minute run (stutter-agent base1 / base2), and the first frames at 60 after each were shown at 30 Hz
// until the panel came back up, a hitch at every switch. With the panel held at 60 Hz a 30 fps stretch is shown by display timing, each image for two refreshes
static void frame_rate(double period) {
    int fps = period > 0 ? (int)(1 / period + 0.5) : 0;
    if (fps < 10 || fps > 240 || !g_win) return;
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *live = vka_rt_live();
    int fr_on = live ? (atomic_load_explicit(&live->present_frame_rate, memory_order_acquire) ? 1 : 0) : 1;
    uint64_t hold_ms = live ? (uint64_t)atomic_load_explicit(&live->present_frame_rate_hold_ms, memory_order_acquire) : 5000ull;
#else
    int fr_on = 1;
    uint64_t hold_ms = 5000ull;
#endif
    if (!fr_on) return;
    {   static int top; static uint64_t top_t;   // the highest rate within the hold; when the game last ran at it
        uint64_t now = now_ns(), hold = hold_ms * 1000000ull;
        if (fps >= top || !hold || now - top_t > hold) { top = fps; top_t = now; }
        fps = top;
    }
    if (fps == g_fps_set) return;
    static int (*set_rate)(ANativeWindow *, float, int8_t); static int looked;   // libnativewindow (API 30), not linked: -landroid does not carry it
    if (!looked) { looked = 1; void *h = dlopen("libnativewindow.so", RTLD_NOW); if (h) set_rate = (int (*)(ANativeWindow *, float, int8_t))dlsym(h, "ANativeWindow_setFrameRate"); }
    int r = set_rate ? set_rate(g_win, (float)fps, ANATIVEWINDOW_FRAME_RATE_COMPATIBILITY_FIXED_SOURCE) : -1;
    VLOG("window frame rate %d fps%s", fps, r ? " (not taken)" : "");
    g_fps_set = fps; g_refresh_n = 1;   // the panel may switch within a few frames
}
void vka_present_rates(int *fps, double *hz) { if (fps) *fps = g_fps_set; if (hz) *hz = g_refresh_ns ? 1e9 / (double)g_refresh_ns : 0; }   // the pace line (vka_perf.c)
static int g_fg_n;    // generated images shown before the current game frame (present thread)
static int g_fg_on;   // frame generation on (present thread): its generated frames follow the panel's refresh (vka_framegen.c), so the refresh is read on while it runs
static void refresh_poll(void) {
    if (!V.display_timing || !vk.vkGetRefreshCycleDurationGOOGLE) return;
    // After a window frame rate change every 30 presents until 300; with frame generation on also every 240 after that (the panel may change on its own: LTPO, thermal)
    static unsigned slow;
    if (g_refresh_n ? ++g_refresh_n % 30 : !g_fg_on || ++slow % 240) return;
    VkRefreshCycleDurationGOOGLE rc;
    // A reading of the same panel mode as the last is the same refresh (the driver's estimate drifts by 0.01-0.02 Hz: 60.22 / 60.23 / 60.24 Hz): taken without a line, and the
    // chain of desired present times goes on; before 2026-11-03 each drift logged a line and restarted the chain (one frame paced from "now" instead of its slot).
    // the same mode is within 3 % (pn_scheduler.h pn_sched_panel_same_mode), not 1 %: an AYN Thor's driver alternates between 120.00 Hz and its panel's 117.9-118.4 Hz
    if (!vk.vkGetRefreshCycleDurationGOOGLE(V.dev, g_swap, &rc) && rc.refreshDuration && rc.refreshDuration != g_refresh_ns) {
        uint64_t a = rc.refreshDuration, b = g_refresh_ns;
        if (pn_sched_panel_same_mode(b, a)) g_refresh_ns = a;   // pn_sched_panel_same_mode (was d * 100 < b)
        else { VLOG("display refresh %.2f Hz", 1e9 / rc.refreshDuration); g_refresh_ns = rc.refreshDuration; g_clock.last_desired = 0; }
    }
    if (g_refresh_n > 300) g_refresh_n = 0;   // settled
}
static VkFormat present_fmt(const pq_item *it, const vka_img *im) {
    if (!im) return VK_FORMAT_UNDEFINED;
    VkFormat own = pn_tex_raw_unorm_twin(im->f.vk); vka_fmt wf;
    if (it->src || !vka_fmt_of(it->t.d.format, &wf)) return own;
    VkFormat w = pn_tex_raw_unorm_twin(wf.vk);
    if (w == own || !(pn_tex_formats_has(&im->fl, im->f.vk, w) || pn_tex_formats_has(&im->fl, im->f.vk, wf.vk))) return own;
    static int told; if (!told++) VLOG("present: window texture serial %llu (NVN format %#x, VkFormat %d) shares an image of VkFormat %d: presented through a view in its own format",
                                      (unsigned long long)it->t.serial, it->t.d.format, wf.vk, im->f.vk);
    return w;
}
// DM_VK_ACQ_CPU_WAIT (live, default 0): the fence slot k's acquire signals next to its semaphore, for the CPU wait before the copy goes to the queue (present_one).
// None while the switch is off, and none while the slot's last acquire still has it pending: a fence is reset only once it has signalled (pn_sched_acq_fence_use)
static VkFence acq_fence(unsigned k) {
    bool on = PRES_LIVE_BOOL(acq_cpu_wait, 0), taken = g_fr[k].acqf_taken;
    int use = pn_sched_acq_fence_use(on, taken, on && taken ? vk.vkGetFenceStatus(V.dev, g_fr[k].acqf) : VK_NOT_READY);
    if (use == PN_ACQ_FENCE_RESET && vk.vkResetFences(V.dev, 1, &g_fr[k].acqf)) return VK_NULL_HANDLE;
    return use == PN_ACQ_FENCE_NONE ? VK_NULL_HANDLE : g_fr[k].acqf;
}
int dm_coop_active_play(void) __attribute__((weak));                // engine/host/hle_coop.c: 1 only when a room/peers or explicit co-op session are active
struct coop_node *dm_coop_node_made(void) __attribute__((weak));   // engine/host/hle_coop.c: absent in a build without the co-op module
static int local_play(void) {
    if (&dm_coop_active_play) return dm_coop_active_play();
    return &dm_coop_node_made && dm_coop_node_made();
}
static int present_one(const pq_item *it) {
    if (!g_surf || vka_hung()) return 0;
    { static int rw = -1; int w = rot_wanted(); if (rw >= 0 && w != rw) { VLOG("DM_VK_PRETRANSFORM=%d: new swapchain", w); g_recreate = 1; } rw = w; }
    if (g_fg_on && !g_pq_sc && pq_wanted()) g_recreate = 1;   // frame generation switched on in game
    if (!g_swap || g_recreate) { if (g_swap) { swap_destroy(0); } if (!swap_create()) return 0; }
    vka_img *im = it->src ? vka_tex_ref(it->src) : vka_tex_acquire(it->t.serial);
    if (!im && !it->src && it->pin) im = vka_tex_ref(it->pin);   // it->pin (DM_VK_PRESENT_BY_STORAGE) only when the serial has no image here either
    g_pfmt = present_fmt(it, im); int ownfmt = im && g_pfmt != pn_tex_raw_unorm_twin(im->f.vk);   // a view in the window texture's format: sampled, never blitted (a blit reads the image's format)
    unsigned k = g_fi++ % NFRAME;
    if (!g_fr[k].cb) {
        if (!g_ppool) { VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = V.qf}; vk.vkCreateCommandPool(V.dev, &pi, NULL, &g_ppool); }
        VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = g_ppool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
        VkFenceCreateInfo fi = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, .flags = VK_FENCE_CREATE_SIGNALED_BIT}; VkSemaphoreCreateInfo sci = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
        vk.vkAllocateCommandBuffers(V.dev, &ai, &g_fr[k].cb); vk.vkCreateFence(V.dev, &fi, NULL, &g_fr[k].fence); vk.vkCreateSemaphore(V.dev, &sci, NULL, &g_fr[k].acq);
        fi.flags = 0;   // unsignalled: the first acquire takes it as it is
        vk.vkCreateFence(V.dev, &fi, NULL, &g_fr[k].acqf);
    }
    // The frame's last copy done, bounded: after a GPU hang (vka_dev.c) nothing more is presented
    VkResult rb_fw = VK_SUCCESS;   // the wait's result is kept for the texture readback below (it was a variable of the loop)
    for (; g_fr[k].submitted && !vka_hung() && (rb_fw = vk.vkWaitForFences(V.dev, 1, &g_fr[k].fence, VK_TRUE, 100000000ull)) == VK_TIMEOUT;) {}
    if (vka_hung()) { VRED_ONCE("GPU hang: nothing more is presented"); vka_tex_drop(im); return 0; }
    // texture readback for the companion runtime (vka_readback.inc): rb is 0 unless a companion's request is queued or its copy in flight, and then this present hands over the copies that rode on
    // frame k's fence, records the queued ones below and notes their fence. After a wait that failed the copy may be in flight still: the slot stays as it is for the next one, unless the device is lost
    int rb = atomic_load_explicit(&vka_rb_on, memory_order_relaxed);
    if (rb_fw == VK_ERROR_DEVICE_LOST) vka_device_lost("vkWaitForFences on a present");
    if (rb && (rb_fw == VK_SUCCESS || rb_fw == VK_ERROR_DEVICE_LOST)) vka_rb_poll(g_fr[k].fence, rb_fw);
    if (rb_fw != VK_SUCCESS) { vka_tex_drop(im); return 0; }
    if (g_fr[k].held) { vka_tex_drop(g_fr[k].held); g_fr[k].held = NULL; }
    if (!fsr_wanted()) pn_vkb_present_fsr_free(g_vkp, k);   // FSR switched off live: frame k's fence is signalled, so its intermediate image is no longer read
    VkFence af = acq_fence(k);
    uint32_t idx; uint64_t t0 = now_ns();
    VkResult r = vk.vkAcquireNextImageKHR(V.dev, g_swap, 1000000000ull, g_fr[k].acq, af, &idx);
    if (af) g_fr[k].acqf_taken = pn_sched_acq_took(r);
    uint64_t acq_dt = now_ns() - t0;
    g_drawable_ns += acq_dt;
    g_fg_acq_ns += acq_dt;   // per-game-frame swapchain acquire wait
    if (r == VK_ERROR_OUT_OF_DATE_KHR) { g_recreate = 1; vka_tex_drop(im); return 0; }
    if (r == VK_SUBOPTIMAL_KHR) suboptimal();   // presented this once; the next present recreates when the size or the rotation changed
    if (pn_sched_acq_timeout(&g_acq_to, r == VK_TIMEOUT)) {   // the presentation engine gives no image back: a new swapchain at the next present (pn_scheduler.h)
        static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("vkAcquireNextImageKHR timed out %d times in a row: a new swapchain", PN_ACQ_TIMEOUTS);
        g_recreate = 1;
    }
    if (r == VK_ERROR_DEVICE_LOST) vka_device_lost("vkAcquireNextImageKHR");
    if (r && r != VK_SUBOPTIMAL_KHR) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("vkAcquireNextImageKHR %d", r); vka_tex_drop(im); return 0; }
    vk.vkResetFences(V.dev, 1, &g_fr[k].fence);
    VkCommandBuffer cb = g_fr[k].cb; vk.vkResetCommandBuffer(cb, 0);
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    vk.vkBeginCommandBuffer(cb, &bi);
    // DM_RES_SCALE (vka_tex.c vka_resscale.inc): from here to the command buffer's end the window texture's size, scale and handle are read under vka_rs_mu,
    // which a change of its scale on the recording thread only tries to take (the present holds the texture across frames, so its holds cannot stand for "in use now")
    int rs_lock = vka_rs_on(); if (rs_lock) pthread_mutex_lock(&vka_rs_mu);
    int cx = 0, cy = 0, cw = im ? (int)im->w : 1, ch = im ? (int)im->h : 1;
    if (it->has_crop && it->crop[2] > 0 && it->crop[3] > 0) { cx = it->crop[0]; cy = it->crop[1]; cw = it->crop[2]; ch = it->crop[3];
        if (im && im->rsc && !vka_rs_rect(im, &cx, &cy, &cw, &ch)) { cx = cy = 0; cw = (int)im->w; ch = (int)im->h; } }   // the game's crop in a scaled window texture's pixels (all of it when nothing is left of the crop)
    int ew = (int)(rot_quarter(g_pre) ? g_ext.height : g_ext.width), eh = (int)(rot_quarter(g_pre) ? g_ext.width : g_ext.height);   // the display, as the user sees it
    // Fit (keep aspect) or stretch to the whole display (DM_VK_STRETCH), at DM_VK_PICTURE_SIZE % of that, placed by nxhost_picture_place; all live (the in-game panel
    // sends the switches through DM_CTL and gives the launcher's touch mapping the same rectangle, PictureFit.rect)
    // DM_VK_PICTURE_ASPECT=<w>:<h> (live; the launcher's Aspect ratio 4:3 sets 4:3): the picture's shape on screen when it is fitted, in place of the crop's own (a native 4:3
    // mod lays its 4:3 picture out in the game's 16:9 frame: shown at 4:3 it fills a 4:3 screen and gets side bars on a 16:9 one). Stretch still fills the screen
    int fw = cw;
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *live = vka_rt_live();
    fw = pn_sched_fit_width(live ? atomic_load_explicit(&live->picture_aspect_packed, memory_order_acquire) : 0u, cw, ch);
#endif
    int fr[4]; pn_sched_fit_rect(ew, eh, fw, ch, stretch_wanted(), picture_size(), g_place_x, g_place_y, fr);
    int dx = fr[0], dy = fr[1], dw = fr[2], dh = fr[3];
    static VkFormat s_last_fmt; static VkFormatProperties s_last_fp;
    VkFormatProperties fp = {0};
    if (im) {
        if (im->f.vk != s_last_fmt) { vk.vkGetPhysicalDeviceFormatProperties(V.pd, im->f.vk, &s_last_fp); s_last_fmt = im->f.vk; }
        fp = s_last_fp;
    }
    int blit = im && im->inited && im->aspect == VK_IMAGE_ASPECT_COLOR_BIT && im->f.kind == 0 && im->samples == 1 && (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_BLIT_SRC_BIT);
    // FSR in place of the blit or the rotated copy for a picture scaled up; switched on live, the swapchain has no attachment views yet: blitted once, and the next swapchain has them.
    // A view that failed on a swapchain made for FSR is not asked for again: each present would make a new swapchain (a queue idle) and fail the same way
    int fsr = blit > 0 && fsr_wanted() && (dw > cw || dh > ch) && (im->usage & VK_IMAGE_USAGE_SAMPLED_BIT)
              && (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT);
    if (!fsr && fsr_wanted() && im) { static int told; if (!told++) VLOG("FSR wanted but not used: blit %d, picture %dx%d -> %dx%d, usage %#x, linear filter %d", blit, cw, ch, dw, dh,
                                                                   (unsigned)im->usage, (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) != 0); }
    if (fsr && !g_sview[idx]) {
        if (!g_sview_fsr) g_recreate = 1;
        else VRED_ONCE("FSR: swapchain image %u has no attachment view: blitted", idx);
        fsr = 0;
    }
    // the CRT look in place of every other scaling step; a texture it cannot sample keeps the present's own path
    int crt = crt_mode() && im && im->inited && im->aspect == VK_IMAGE_ASPECT_COLOR_BIT && im->f.kind == 0 && im->samples == 1 && (im->usage & VK_IMAGE_USAGE_SAMPLED_BIT)
              && (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) && g_sview[idx];
    if (crt_mode() && im && !crt) { static int told; if (!told++) VLOG("CRT wanted but not used: usage %#x, linear filter %d, attachment view %d", (unsigned)im->usage,
                                                                        (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) != 0, g_sview[idx] != VK_NULL_HANDLE); }
    // SGSR 1 for a picture scaled up, on the same conditions as FSR; a texture it cannot sample keeps the present's own path
    int sgsr = !crt && sgsr_wanted() && im && im->inited && im->aspect == VK_IMAGE_ASPECT_COLOR_BIT && im->f.kind == 0 && im->samples == 1 && (im->usage & VK_IMAGE_USAGE_SAMPLED_BIT)
               && (dw > cw || dh > ch) && (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) && g_sview[idx];
    if (!crt && sgsr_wanted() && im && !sgsr && (dw > cw || dh > ch) && !pn_vkb_present_sgsr_failed(g_vkp)) { static int told; if (!told++) VLOG("SGSR 1 wanted but not used: picture %dx%d -> %dx%d, usage %#x, linear filter %d, attachment view %d", cw, ch, dw, dh,
                                                                                (unsigned)im->usage, (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) != 0, g_sview[idx] != VK_NULL_HANDLE); }
    const PnVkbPresentTarget to = {cb, k, (uint64_t)g_simg[idx], (uint64_t)g_sview[idx], g_swap_fmt, g_ext.width, g_ext.height, g_pre};
    PnVkbPresentPicture pic = {.part = {cx, cy, cw, ch}, .place = {dx, dy, dw, dh}, .bottom_up = vka_present_origin_ll(), .swap_rb = vka_swap_rb(),
        .linear = (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) && !present_nearest()};   // DM_VK_PRESENT_NEAREST: the launcher's Upscaler, nearest neighbor
    if (im) { pic.format = g_pfmt ? g_pfmt : pn_tex_raw_unorm_twin(im->f.vk); pic.serial = im->serial; pic.nvn_format = im->d.format; pic.width = im->w; pic.height = im->h; pic.image = im; }
    if (crt && pn_vkb_present_scaled(g_vkp, PnVkbPresentScaler_Crt, &to, &pic)) {
        blit = -1;
    } else if (sgsr && pn_vkb_present_scaled(g_vkp, PnVkbPresentScaler_Sgsr, &to, &pic)) {
        blit = -1;
    } else if (fsr && pn_vkb_present_scaled(g_vkp, PnVkbPresentScaler_Fsr, &to, &pic)) {
        blit = -1;
    } else if (rot_rotates(g_pre) || vka_swap_rb() || (ownfmt && g_sview[idx])) {
        int ok = im && im->inited && im->aspect == VK_IMAGE_ASPECT_COLOR_BIT && im->f.kind == 0 && im->samples == 1 && (im->usage & VK_IMAGE_USAGE_SAMPLED_BIT) && g_sview[idx];
        if (ok) vka_barrier(cb);   // the replay's writes to the window texture (earlier submissions, in submission order)
        else if (im) VRED_ONCE("window texture serial %llu (format %#x) cannot be sampled for the rotated copy: presented black", (unsigned long long)im->serial, im->d.format);
        if (!ok) pic.image = NULL;
        pn_vkb_present_turned(g_vkp, &to, &pic);
        blit = -1;
    } else vka_img_barrier(cb, g_simg[idx], VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
    if (blit < 0) {}
    else if (!blit || dw < ew || dh < eh) {   // the bars: dx or dy is 0 for a picture against an edge
        VkClearColorValue black = {{0, 0, 0, 1}}; VkImageSubresourceRange rg = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        vk.vkCmdClearColorImage(cb, g_simg[idx], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &black, 1, &rg);
        vka_barrier(cb);
    }
    if (blit > 0) {
        vka_barrier(cb);   // the replay's writes to the window texture (earlier submissions, in submission order)
        int y0 = cy, y1 = cy + ch; if (vka_present_origin_ll()) { y0 = cy + ch; y1 = cy; }   // lower-left origin: the window texture is stored bottom-up (the window's origin, vka_present_origin_ll)
        VkImageBlit b = {{VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{cx, y0, 0}, {cx + cw, y1, 1}}, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {{dx, dy, 0}, {dx + dw, dy + dh, 1}}};
        vk.vkCmdBlitImage(cb, im->img, VK_IMAGE_LAYOUT_GENERAL, g_simg[idx], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &b,
                          (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT) && !present_nearest() ? VK_FILTER_LINEAR : VK_FILTER_NEAREST);
    } else if (im && !blit) VRED_ONCE("window texture serial %llu (format %#x) cannot be blitted to the swapchain: presented black", (unsigned long long)im->serial, im->d.format);
    if (blit >= 0) vka_img_barrier(cb, g_simg[idx], VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR);
    // the launcher's overlay over the picture (generated frames too)
    if (ovl_wanted())
        pn_vkb_present_overlay(g_vkp, &to);
    if (!it->src) vka_ctl_shot_record(cb, im, g_pfmt, cx, cy, cw, ch);   // the game's own frames only
    if (rb) vka_rb_record(cb);   // texture readback: a companion's queued copies ride in this command buffer (above)
    vk.vkEndCommandBuffer(cb);
    if (rs_lock) pthread_mutex_unlock(&vka_rs_mu);   // (above)
    VkSemaphore ws[2] = {g_fr[k].acq, V.tl}; uint64_t wv[2] = {0, it->fence}; VkPipelineStageFlags st[2] = {VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT};   // the image's first barrier is ALL_COMMANDS
    VkTimelineSemaphoreSubmitInfo ti = {VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, .waitSemaphoreValueCount = 2, .pWaitSemaphoreValues = wv, .signalSemaphoreValueCount = 1, .pSignalSemaphoreValues = wv};
    VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .pNext = &ti, .waitSemaphoreCount = it->fence ? 2 : 1, .pWaitSemaphores = ws, .pWaitDstStageMask = st,
                       .commandBufferCount = 1, .pCommandBuffers = &cb, .signalSemaphoreCount = 1, .pSignalSemaphores = &g_sdone[idx]};
    if (!it->fence) ti.waitSemaphoreValueCount = 1;
    // the content-rate hint follows the effective cap; frame generation keeps its output rate.
    double vote_period = it->period;
    if (!g_fg_on) {
        int nxhost_fps_limit_get(void) __attribute__((weak));
        int lim = &nxhost_fps_limit_get ? nxhost_fps_limit_get() : 0;
        if (lim > 0 && vote_period < 1.0 / lim) vote_period = 1.0 / lim;
        vote_period = pn_sched_panel_cap_vote(vote_period, lim, g_refresh_ns);   // a cap the panel has no mode for: 120 Hz (pn_scheduler.h)
    }
    frame_rate(vote_period); refresh_poll();

    // The frame done on the GPU before the queue lock is taken: a submission that waits for a timeline value still pending can block inside vkQueueSubmit until it is
    // signalled (Turnip on KGSL emulates timeline semaphores: 25-35 ms a frame with the lock held, so every replay submission behind it waited; Ocarina of Time's note).
    // The copy cannot start before the frame ends anyway; only a value already handed to the queue is waited for here (a later one is handled under the lock below)
    // PR #164: with host-signalled timelines a game may be faster without the CPU wait: Android otherwise stalls in queueBuffer under the queue
    // lock. The submit below still waits for it->fence. DM_VK_PRESENT_TL_NO_PREWAIT=1 (a profile option, recommended for a measured driver: the game's game.tsv)
    // makes that the default; frame generation and an explicit DM_VK_PRESENT_PREWAIT still decide over it
    int pw_env = -1, no_pw = 0;
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    const struct PnEngineConfig *pw_cfg = vka_rt_cfg();
    no_pw = pw_cfg && pw_cfg->present.tl_no_prewait;
    if (live) pw_env = atomic_load_explicit(&live->present_prewait, memory_order_acquire);
#endif
    int pw = pn_sched_present_prewait(pw_env, V.tl_host, no_pw, g_fg_on);   // PEANUTS: the default is read live (frame generation can start after the first present); an explicit 0 / 1 wins
    // DM_VK_LATENCY=2 leaves this wait out for some frames, as DM_VK_PRESENT_PREWAIT=0 does for all, where nothing else decides it
    if (it->ticket && PN_SCHED(pn_sched_latency_on(), 0) && !PN_SCHED(pn_sched_latency_wait(it->ticket, pw && pw_env < 0 && !g_fg_on && !local_play() && it->fence && it->fence <= __atomic_load_n(&V.tl_queued, __ATOMIC_ACQUIRE)), 1)) pw = 0;
    if (it->fence && !vka_hung() && pw && it->fence <= __atomic_load_n(&V.tl_queued, __ATOMIC_ACQUIRE)) {
        uint64_t gt0 = now_ns();
        VkResult vka_tl_wait(VkSemaphore s, uint64_t v, uint64_t timeout_ns); vka_tl_wait(V.tl, it->fence, vka_hang_ns());   // a timeout: the submission below waits as before, and the hang handling sees it
        g_fg_gpu_ns += now_ns() - gt0;   // game's GPU wait (excludes present's copy fence)
    }
    // The acquired image free before the queue lock is taken (DM_VK_ACQ_CPU_WAIT): with FIFO an acquire returns while the display still shows the image, and a copy submitted
    // then holds the one queue, with everything the replay submits after it, until the image comes back. The copy cannot start before that anyway, so only this thread
    // waits. The submission keeps the acquire's semaphore: after a wait that ran out it holds the queue as it does without the switch
    if (af) {
        VkResult ar = VK_TIMEOUT;
        uint64_t at0 = now_ns(), aw = 0, step;
        while ((step = pn_sched_acq_wait_step(ar, aw, vka_hung()))) {
            ar = vk.vkWaitForFences(V.dev, 1, &af, VK_TRUE, step);
            aw = now_ns() - at0;
        }
        if (ar == VK_ERROR_DEVICE_LOST) vka_device_lost("vkWaitForFences on the acquired image");
        pn_sched_acq_wait_note(aw, ar != VK_SUCCESS);
        g_fg_acq_ns += aw;   // the display holding the image back, as a wait inside the acquire is
    }
    // No gate pending when the copy goes to the queue (vka_dev.c vka_gate_drain_until): on Turnip the driver would hold the copy back behind the gated work while Android already shows the image.
    // DM_VK_PRESENT_GATE_WAIT=<ms> (live; the HAL's present_gate_wait_ms: 30 on Turnip, 0 = off elsewhere): the longest wait, after which the present goes on as before
    double gw_ms = (double)vka_hal_defaults()->present_gate_wait_ms;
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    float gw_raw = live ? pres_live_f32(&live->present_gate_wait_ms_bits, -1.0f) : -1.0f;
    if (gw_raw >= 0.0f) gw_ms = gw_raw;
#endif
    uint64_t gw_ns = (uint64_t)(gw_ms * 1e6), gw_t0 = now_ns(), gw_until = gw_t0 + gw_ns; int gw_had = 0, gw_left = 0;   // (the deadline can pass while the queue lock is dropped)
    for (;;) {
        pthread_mutex_lock(&V.qmu);
        gw_left = vka_hung() ? 0 : vka_gate_pending();
        if (!gw_left || !gw_ns || now_ns() >= gw_until) break;
        pthread_mutex_unlock(&V.qmu);   // (the replay's gated submission and its opening need no lock of ours, but its other submissions take this one)
        gw_had = 1; vka_gate_drain_until(gw_until);
    }
    char gw_line[256];   // (noted under the queue lock)
    if (pn_sched_gate_wait_note(gw_had ? now_ns() - gw_t0 : 0, gw_had, gw_left > 0, gw_ns != 0, gw_line, sizeof gw_line)) VLOG("%s", gw_line);
    // Never a wait for a value no earlier submission signals: the queue runs its batches in order, so the copy would wait for a submission queued behind it, and neither ever runs (gpb_present takes vka_fence_queued for that; this holds it under the queue lock)
    if (wv[1] > V.tl_queued) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 4) VRED("present ticket %llu waited for fence %llu, %llu is the last handed to the queue: waits for that", (unsigned long long)it->ticket, (unsigned long long)wv[1], (unsigned long long)V.tl_queued); wv[1] = V.tl_queued; }
    // Test switch DM_VK_TEST_HANG=<mode>,<ticket>: at that present the copy waits for a timeline value no earlier batch signals, as the present did before it took
    // vka_fence_queued. Mode 1: the next fence (a later submission signals it: the wait-before-signal on one queue); mode 2: a value nothing ever signals (a sure stall, for
    // the hang handling). Not set in the product
    {
        static int mode = -1, at = 600;
        if (mode < 0) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
            const struct PnEngineConfig *cfg = vka_rt_cfg();
            mode = cfg ? cfg->present.test_hang_mode : 0;
            at = cfg && cfg->present.test_hang_at > 0 ? cfg->present.test_hang_at : 600;
#else
            mode = 0; at = 600;
#endif
        }
        if (mode && it->ticket == (uint64_t)at && it->fence) { wv[1] = mode == 1 ? vka_fence_last() + 1 : V.tl_queued + 1000000000ull;
            VRED("DM_VK_TEST_HANG=%d: present ticket %llu waits for fence %llu (%llu handed to the queue)", mode, (unsigned long long)it->ticket, (unsigned long long)wv[1], (unsigned long long)V.tl_queued); }
    }
    void vka_qhold_add(int k, uint64_t ns); uint64_t th0 = now_ns();
    r = vka_hung() ? VK_ERROR_DEVICE_LOST : vk.vkQueueSubmit(V.q, 1, &si, g_fr[k].fence);
    uint64_t th1 = now_ns();
    int own = g_fg_on && g_pq_sc && PRES_LIVE_BOOL(present_queue, 1);   // DM_VK_PRESENT_QUEUE: vkQueuePresentKHR waits in Android for the generated image before this one; on a queue of its own the replay's is free
    if (own) pthread_mutex_unlock(&V.qmu);
    VkResult pr = r;
    if (!r) {
        // The desired time (rt-scheduler present_time.rs), chosen after the GPU, gate and queue waits and the submission
        int nxhost_fps_limit_get(void) __attribute__((weak));
        const PnPresentImage ask = {.now = now_ns(), .refresh = g_refresh_ns, .period = (uint64_t)((it->hold > 0 ? it->hold : it->period) * 1e9),
            // PEANUTS(upstream-candidate): honor the compositor queue deadline, not merely a future desired-present timestamp.
            .deadline = PRES_LIVE_BOOL(present_deadline, 1) ? atomic_load_explicit(&g_presentation_deadline, memory_order_relaxed) : 0,
            .limit = &nxhost_fps_limit_get ? nxhost_fps_limit_get() : 0, .game = it->ticket != 0, .framegen = g_fg_on, .generated = g_fg_n != 0,
            .grid_on = present_grid_on(), .fg_grid_on = PRES_LIVE_BOOL(fg_grid, 0)};
        const PnPresentTime at = pn_sched_present_time(&g_clock, &ask);
        atomic_fetch_add_explicit(&g_grid_timed, at.grid && it->ticket, memory_order_relaxed);
        atomic_fetch_add_explicit(&g_grid_late, at.late, memory_order_relaxed);
        atomic_fetch_add_explicit(&g_grid_presents, it->ticket != 0, memory_order_relaxed);
        VkPresentTimeGOOGLE pt = {(uint32_t)it->ticket, at.want};
        VkPresentTimesInfoGOOGLE ptv = {VK_STRUCTURE_TYPE_PRESENT_TIMES_INFO_GOOGLE, .swapchainCount = 1, .pTimes = &pt};
        VkPresentInfoKHR pi = {VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .pNext = (V.display_timing && !g_swap_mailbox) ? &ptv : NULL, .waitSemaphoreCount = 1, .pWaitSemaphores = &g_sdone[idx], .swapchainCount = 1, .pSwapchains = &g_swap, .pImageIndices = &idx};
        int trace = present_trace_on();   // the original target as well as the API timestamp: a midpoint request and a missed GPU deadline are different failures
        if (trace) VLOG("present trace queue id=%u at=%llu want=%llu grid=%llu panel=%llu period=%llu submit=%llu lead=%llu",
                        pt.presentID, (unsigned long long)now_ns(), (unsigned long long)at.want, (unsigned long long)at.grid,
                        (unsigned long long)g_clock.panel.period, (unsigned long long)at.period, (unsigned long long)(th1 - th0), (unsigned long long)at.lead);
        pr = vk.vkQueuePresentKHR(own ? V.pq : V.q, &pi);
        { extern _Atomic uint64_t dm_present_ns; atomic_store_explicit(&dm_present_ns, now_ns(), memory_order_relaxed); }   // DM_HITCH_DUMP's clock (hle_thread.c)
        if (trace) VLOG("present trace return id=%u at=%llu result=%d locked=%llu own=%d", pt.presentID, (unsigned long long)now_ns(), pr, (unsigned long long)((own ? th1 : now_ns()) - th0), own);
    }
    vka_qhold_add(0, th1 - th0);
    vka_qhold_add(own ? 3 : 1, now_ns() - th1);
    if (!own)
        pthread_mutex_unlock(&V.qmu);
    g_fr[k].held = im;
    g_fr[k].submitted = !r;   // a failed submission leaves the fence reset: nothing would ever signal it, and the wait for slot k would not end
    if (!r && it->ticket && PN_SCHED(pn_sched_latency_on(), 0)) PN_SCHED(pn_sched_latency_queued(it->ticket, th1, now_ns()), (void)0);
    if (!r) vka_ctl_shot_done(g_fr[k].fence);
    if (rb) vka_rb_submitted(g_fr[k].fence, !r);   // texture readback: the copies recorded above are done when this fence signals
    if (r == VK_ERROR_DEVICE_LOST || pr == VK_ERROR_DEVICE_LOST) vka_device_lost(r ? "the present's submission" : "vkQueuePresentKHR");
    if (r) {
        static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("present submission %d", r);
        if (r == VK_ERROR_DEVICE_LOST) return 0;
        // The acquired image was not presented and nothing waited on the acquire semaphore: a new swapchain at the next present gives the image back, a new semaphore
        // replaces the signalled one
        swap_destroy(0);
        VkSemaphoreCreateInfo sci = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
        vk.vkDestroySemaphore(V.dev, g_fr[k].acq, NULL); vk.vkCreateSemaphore(V.dev, &sci, NULL, &g_fr[k].acq);
        return 0;
    }
    if (!pr || pr == VK_SUBOPTIMAL_KHR) vka_wd_presented();   // (the watchdog's "no present" clock)
    if (pr == VK_ERROR_OUT_OF_DATE_KHR) g_recreate = 1;
    else if (pr == VK_SUBOPTIMAL_KHR) suboptimal();
    else if (pr) { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 8) VRED("vkQueuePresentKHR %d", pr); }
    timing_poll();
    return 1;
}

void vka_perf_thread(int nice); void vka_perf_frame(double period_s);   // vka_perf.c
static void *present_main(void *arg) {
    (void)arg; pthread_setname_np(pthread_self(), "vk-present"); vka_fp_host("vk-present"); vka_perf_thread(-8);
    pthread_mutex_lock(&g_pmu);
    uint64_t prev_acq_ns = 0, prev_gpu_ns = 0;
    for (;;) {
        uint64_t pq_t0 = now_ns();
        while (g_pq_read == g_pq_fill && g_win_ack == g_win_gen) pthread_cond_wait(&g_pcv, &g_pmu);
        uint64_t pq_wait_ns = now_ns() - pq_t0;
        if (g_win_ack != g_win_gen) { window_take(); prev_acq_ns = prev_gpu_ns = 0; continue; }
        pq_item it = g_pq[g_pq_read % PQ]; g_pq_read++;
        if (PN_SCHED(pn_sched_latency_on(), 0)) pthread_cond_broadcast(&g_pcv);   // latency_frame waits for this
        pthread_mutex_unlock(&g_pmu);
        vka_img *gen[VKA_FG_MAX];
        double hold = 0, out_period = 0;
        uint64_t fg_wait_ns = 0;   // frame generation: the images shown before this frame, each for hold seconds
        if (vka_rs_on()) pthread_mutex_lock(&vka_rs_mu);   // DM_RES_SCALE: frame generation reads the window texture's size and handle too (present_one)
        int ng = g_surf ? vka_fg_frame(it.t.serial, it.has_crop ? it.crop : NULL, it.period, it.fence, (int)it.t.d.format,
                                       (double)prev_acq_ns / 1e9, (double)(pq_wait_ns + prev_gpu_ns) / 1e9, gen, &hold, &out_period, &fg_wait_ns) : 0;
        if (vka_rs_on()) pthread_mutex_unlock(&vka_rs_mu);
        double game_period = it.period;
        g_fg_on = out_period > 0;
        g_fg_n = ng;
        if (out_period > 0) it.period = out_period;
        g_fg_acq_ns = 0; g_fg_gpu_ns = fg_wait_ns;   // frame generation's wait for this frame's fence is game wait too
        // DM_LSFG_GEN_PREWAIT (live, default 1): a generated frame's copy carries the game frame's fence, so present_one gives it the CPU pre-wait (DM_VK_PRESENT_PREWAIT)
        // and its submission waits for that timeline value as the game frame's does. With fence 0 the copy went to the queue at once, and with host-signalled timelines the
        // driver could hold it back while Android already showed the image (black bands on the AYN Thor, gone with DM_VK_TL_HOST=0). 0: fence 0, as before
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
        struct PnLiveControls *live = vka_rt_live();
        int gen_pw = ng ? (live ? (atomic_load_explicit(&live->lsfg_gen_prewait, memory_order_acquire) ? 1 : 0) : 1) : 0;   // PEANUTS
#else
        int gen_pw = ng ? 1 : 0;   // PEANUTS
#endif
        g_clock.grid.before = 0;   // a new game frame: pn_sched_panel_meter_next counts its images
        for (int g = 0; g < ng; g++) { pq_item gi = it; gi.src = gen[g]; gi.has_crop = 0; gi.ticket = 0; gi.fence = gen_pw ? it.fence : 0; gi.hold = hold; vka_fps_note(present_one(&gi), 1); }   // PEANUTS: gi.fence (DM_LSFG_GEN_PREWAIT)
        it.hold = ng ? hold : game_period;
        int shown = present_one(&it);
        vka_tex_drop(it.pin);   // the game's present's hold (vka_present_fill)
        prev_acq_ns = g_fg_acq_ns; prev_gpu_ns = g_fg_gpu_ns;
        // The game's present already counted this frame (nvn_present.c dump_frame calls dm_guest_frame_tick, the `[nvn] frame` count): a second tick here ran the
        // DM_KEYS / DM_REC frame count and the DM_DETCLOCK clock at twice that count on Android (GitHub issue #2462)
        if (shown && peanuts_tick) peanuts_tick();   // the companion's per-frame tick (engine/peanuts)
        if (!shown || !V.display_timing || g_swap_mailbox) pres_note(it.ticket, shown ? now_ns() / 1e9 : -1);
        vka_fps_note(shown, 0);
        if (PN_SCHED(pn_sched_latency_on(), 0)) { char line[2048]; if (PN_SCHED(pn_sched_latency_report(it.ticket, line, sizeof line), (line[0] = 0))) VLOG("%s", line); }
        pthread_mutex_lock(&g_pmu);
        if (it.ticket > g_pq_done) g_pq_done = it.ticket;
        pthread_cond_broadcast(&g_pcv);
    }
    return NULL;
}
void vka_present_init(void) {
    pthread_t th;
    if (V.pq_refused) VRED("vkCreateDevice with a queue for presents alone: %d; made without it", V.pq_refused);
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    if (vka_rt_cfg()) PN_SCHED(pn_sched_latency_start(vka_rt_cfg()->present.latency, vka_rt_cfg()->present.pacing, now_ns()), (void)0);
#endif
    if (pthread_create(&th, NULL, present_main, NULL)) { VRED("cannot start the present thread"); return; }
    pthread_detach(th);
    pthread_mutex_lock(&g_pmu); g_thread_up = 1; pthread_mutex_unlock(&g_pmu);
}

// The present in two steps: the ticket when the game presents (vka_present_reserve, the game's thread: its order and the bound on frames in flight), the frame when the replay
// has handed every submission before it to the queue (vka_present_fill, the replay's thread). Without the replay worker both run at once (gpb_present)
void vka_floor_present(uint64_t dt_ns);   // actual game-frame present interval for host-DCVS floor_auto
uint64_t vka_present_reserve(void) {
    { static _Atomic uint64_t plast; uint64_t pn = now_ns(), p0 = atomic_exchange_explicit(&plast, pn, memory_order_relaxed); if (p0 && pn > p0) vka_floor_present(pn - p0); }   // actual game-frame present interval for host-DCVS floor_auto
    pthread_mutex_lock(&g_pmu);
    if (!g_thread_up) { uint64_t tk = ++g_pq_in; g_pq_read = g_pq_done = g_pq_fill = tk; pres_note(tk, -1); pthread_mutex_unlock(&g_pmu); return tk; }
    if (g_pq_in - g_pq_read >= PQ) {   // (the game's thread waits for the present thread: a watchdog stamp)
        uint64_t wd = vka_wd_enter(VKA_WD_WORKER_ROOM);
        while (g_pq_in - g_pq_read >= PQ) pthread_cond_wait(&g_pcv, &g_pmu);
        vka_wd_leave(wd);
    }
    uint64_t tk = ++g_pq_in;
    pthread_mutex_unlock(&g_pmu);
    if (PN_SCHED(pn_sched_latency_on(), 0)) { int nxhost_fps_limit_get(void) __attribute__((weak)); uint64_t dr; gpb_stats(NULL, &dr); PN_SCHED(pn_sched_latency_present(tk, dr, &nxhost_fps_limit_get ? nxhost_fps_limit_get() : 0, now_ns()), (void)dr); }
    return tk;
}
void vka_present_fill(uint64_t tk, const tex_t *t, double period_s, const int crop[4], vka_img *pin) {   // pin, taken on the game's thread before it can finalize the texture
    vka_perf_frame(period_s);
    pthread_mutex_lock(&g_pmu);
    if (!g_thread_up || tk <= g_pq_fill) { pthread_mutex_unlock(&g_pmu); vka_tex_drop(pin); return; }   // vka_tex_drop(pin)
    if (g_diag & PN_VKB_DIAG_OVERLAP) pn_vkb_overlap_present();
    pq_item *it = &g_pq[(tk - 1) % PQ];
    it->t = *t; it->period = period_s; it->has_crop = crop != NULL; if (crop) memcpy(it->crop, crop, sizeof it->crop);
    // The last submission handed to the queue, not the last fence reserved: a submission another thread is still recording (its fence taken at the top of gpb_sub_commit) would
    // be queued after this copy, which then waits for it forever (a wait-before-signal on one queue). On the Adreno 840 phone that froze the queue while the first level loaded
    // (fence N+2 never reached at N, android-perf c1ff15fa, three runs), and the compositor waiting on the frame restarted the system server
    it->ticket = tk; it->fence = vka_fence_queued(); it->src = NULL; it->hold = 0; it->pin = pin;   // it->pin
    uint64_t res = vka_fence_last();
    if (res > it->fence && !vka_worker_on()) { static _Atomic uint64_t n; uint64_t k = atomic_fetch_add(&n, 1) + 1;
        if (k <= 3 || !(k & (k - 1))) VLOG("present ticket %llu came while fence %llu was still being recorded (%llu queued): the present waits for %llu (%llu such presents)",
                                           (unsigned long long)tk, (unsigned long long)res, (unsigned long long)it->fence, (unsigned long long)it->fence, (unsigned long long)k); }
    if (PN_SCHED(pn_sched_latency_on(), 0)) PN_SCHED(pn_sched_latency_recorded(tk, it->fence), (void)0);
    g_pq_fill = tk;
    pthread_cond_broadcast(&g_pcv);
    pthread_mutex_unlock(&g_pmu);
}
uint64_t vka_present_inline(const tex_t *t, double period_s, const int crop[4]) {
    uint64_t tk = vka_present_reserve();
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    struct PnLiveControls *live = vka_rt_live();
    int by_storage = live ? (atomic_load_explicit(&live->present_by_storage, memory_order_acquire) ? 1 : 0) : 1;
#else
    int by_storage = 1;
#endif
    vka_present_fill(tk, t, period_s, crop, by_storage ? vka_tex_acquire_tex(t) : NULL);
    return tk;
}   // PEANUTS(upstream-candidate): the pin
static void present_wait(uint64_t tk) { pthread_mutex_lock(&g_pmu); while (g_pq_done < tk) pthread_cond_wait(&g_pcv, &g_pmu); pthread_mutex_unlock(&g_pmu); }
void gpb_present_flush(void) { pthread_mutex_lock(&g_pmu); uint64_t h = g_pq_in; pthread_mutex_unlock(&g_pmu); present_wait(h); }
// The acquire sync of a window image (hle_nvn.c WindowAcquireTexture): the fence of the commits that drew it when it was last presented, not every commit so far. By the time
// the acquire returns, the present of that image has been handed to the queue (gpb_present_wait of its ticket), its copy waiting for that fence; the game's later
// submissions come after it on the one queue and begin with a full barrier, so they cannot write the image before the copy has read it. Waiting for every commit made the
// game wait for its own last frame at each acquire: Donkey Kong Bananza's level blocked ~64 ms a frame in SyncWait, recording (~45 ms) and GPU (~30 ms) one after the other
uint64_t gpb_acquire_fence(uint64_t presented) { return presented; }
double gpb_presented_time(uint64_t n) { return g_pres[n % PRING].n == n ? g_pres[n % PRING].t : 0; }
// The present tickets reserved and shown (the layer's frame history, hle_vi.c ListFrameHistory)
void gpb_present_progress(uint64_t *queued, uint64_t *done) { pthread_mutex_lock(&g_pmu); *queued = g_pq_in; *done = g_pq_done; pthread_mutex_unlock(&g_pmu); }
int gpb_has_window(void) { return g_surf != VK_NULL_HANDLE; }
int gpb_display_hz(void) { return !g_surf ? 0 : g_refresh_ns ? (int)(1e9 / g_refresh_ns + 0.5) : 60; }
uint64_t vka_refresh_ns(void) { return g_refresh_ns; }   // the panel's refresh period (display timing; 0 = not known). Present thread
int gpb_fps_target(void) {
    static int v = -1;
    if (v < 0) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
        const struct PnEngineConfig *cfg = vka_rt_cfg();
        if (!cfg) return 60;
        int f = cfg->present.dm_fps;
        v = (f == 30 || f == 60) ? f : 60;
#else
        v = 60;
#endif
    }
    return v;
}
uint64_t gpb_drawable_ns_take(void) { uint64_t v = g_drawable_ns; g_drawable_ns = 0; return v; }
void gpb_xv_window_tex(uint64_t serial) { (void)serial; }
// No display link on Android: hle_nvn.c paces acquires by its own clock, and FIFO plus display timing hold each image on screen
int gpb_link_active(void) { return 0; }
int gpb_link_rate(void) { return 0; }
int gpb_link_stalled(void) { return 0; }
int gpb_link_tick(uint64_t n, double *target, double *lead_ms, int *ticks, double *gap_ms) { (void)n; if (target) *target = 0; if (lead_ms) *lead_ms = 0; if (ticks) *ticks = 0; if (gap_ms) *gap_ms = 0; return 0; }
int gpb_link_wait_tick(int vsyncs, uint64_t timeout_ns) { (void)vsyncs; (void)timeout_ns; return 0; }
int gpb_link_wait_ticks(int ticks, uint64_t timeout_ns) { (void)ticks; (void)timeout_ns; return 0; }
// PEANUTS begin: the panel's measured refresh for the host's pacing clocks, and the statistics line (pn_scheduler.h)
// A pacing period in whole refreshes of the panel (DM_VK_PACE_PANEL, live, default 1): the acquire pacer's slot period (hle_nvn.c), the frame limiter's (hle_fpslock.c)
// and the vi vsync event's (hle_sdk16.c). The period as given when the switch is off, nothing is measured yet, it is no whole number of refreshes within 2 %,
// or local play is on (pn_sched_panel_tick). Any thread
uint64_t vka_panel_tick(uint64_t period_ns) {
    return pn_sched_panel_tick(period_ns, atomic_load_explicit(&g_panel_ns, memory_order_relaxed), pace_panel_on(), local_play());
}
// The game's next frame (rt-scheduler's pacing.rs): held for the present thread, at most 50 ms (the replay may itself wait for the game), then put off for later input
static void latency_frame(void) {
    int hold = PN_SCHED(pn_sched_latency_hold(g_fg_on || local_play()), 0), held = 0;
    struct timespec dl; clock_gettime(CLOCK_REALTIME, &dl);
    dl.tv_nsec += 50000000; if (dl.tv_nsec >= 1000000000) { dl.tv_sec++; dl.tv_nsec -= 1000000000; }
    pthread_mutex_lock(&g_pmu);
    for (int r = 0; hold && !r && g_pq_read < g_pq_in; held = 1) r = pthread_cond_timedwait(&g_pcv, &g_pmu, &dl);
    double period = g_pq_fill ? g_pq[(g_pq_fill - 1) % PQ].period : 0;
    pthread_mutex_unlock(&g_pmu);
    PN_SCHED(pn_sched_latency_acquired(now_ns(), vka_panel_tick((uint64_t)(period * 1e9)), dm_nvn_frame_count(), gpb_gpu_ms, held), (void)period);
}
void gpb_present_wait(uint64_t tk) {
    present_wait(tk);
    if (PN_SCHED(pn_sched_latency_on(), 0)) latency_frame();
}
// One line per statistics window of the game's thread (nvn_present.c tsummary, after its on-screen line): the panel's period, what the acquire pacer ticks on, and how
// many refreshes each game frame stayed on screen. iv_ms: the window's on-screen intervals (-1 discarded, 0 no reading); nominal_ns / tick_ns: the pacer's period on
// the host's clock and the one it used at the last present
int nxhost_peanuts_rt_state(void) __attribute__((weak)); unsigned peanuts_frame_polls(void) __attribute__((weak));
void vka_panel_line(unsigned long long frame, const double *iv_ms, unsigned n, uint64_t nominal_ns, uint64_t tick_ns) {
    uint64_t p = atomic_load_explicit(&g_panel_ns, memory_order_relaxed), seed = atomic_load_explicit(&g_panel_seed, memory_order_relaxed);
    double ref = p ? p / 1e6 : seed ? seed / 1e6 : 1000.0 / 60;
    uint32_t h[6];   // [0] no timing, [1..4] shown for 1 / 2 / 3 / 4+ refreshes, [5] discarded
    pn_sched_panel_spread(iv_ms, n, ref, h);
    char acq[160];
    pn_sched_acq_wait_text(acq, sizeof acq);
    const char *src = !nominal_ns ? "no pacing" : !pace_panel_on() ? "fallback: DM_VK_PACE_PANEL=0" : !p ? "fallback: no measured refresh"
                    : local_play() ? "fallback: local play" : pn_sched_panel_fit(nominal_ns, p) == nominal_ns && tick_ns == nominal_ns && nominal_ns % p ? "fallback: no whole number of refreshes" : "panel";
    int rs = &nxhost_peanuts_rt_state ? nxhost_peanuts_rt_state() : -1; char comp[64];
    if (rs == 1) snprintf(comp, sizeof comp, "loaded, its page asked for %u times", &peanuts_frame_polls ? peanuts_frame_polls() : 0);
    else snprintf(comp, sizeof comp, "%s", rs < 0 ? "not in this build" : rs == 0 ? "pending" : rs == 2 ? "none" : "refused");
    VLOG("panel up to frame %llu: refresh %.3f ms (%.2f Hz, %s); acquire pacer %.3f ms a frame (%s); on-screen for 1 / 2 / 3 / 4+ refreshes: %u / %u / %u / %u frames, no timing %u, discarded %u; "
         "desired present times on the grid: %u of %u presents, %u started over late%s%s; companion %s",
         frame, ref, 1000.0 / ref, p ? "measured" : seed ? "the driver's figure, not measured yet" : "not known, 60 Hz assumed", tick_ns / 1e6, src, h[1], h[2], h[3], h[4], h[0], h[5],
         atomic_exchange_explicit(&g_grid_timed, 0, memory_order_relaxed), atomic_exchange_explicit(&g_grid_presents, 0, memory_order_relaxed), atomic_exchange_explicit(&g_grid_late, 0, memory_order_relaxed),
         present_grid_on() ? "" : " (DM_VK_PRESENT_GRID=0)", acq, comp);
}

static void *selftest_main(void *arg) { vka_fp_host("vk-selftest"); int r = nxhost_vk_selftest(NULL, (int)(intptr_t)arg); VLOG("selftest (NXHOST_VK_SELFTEST) ended: %s", r ? "FAILED" : "passed"); return NULL; }
