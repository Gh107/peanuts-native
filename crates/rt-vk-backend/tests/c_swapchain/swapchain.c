// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The launcher's window as a surface and the swapchain on it, through random lives: every Vulkan call with its values and in its order, every answer, every log
// line and the state after each step go into a sum. generate.py puts the code of vka_present.c where it says SWAPCHAIN: as it was in C, or today's, which calls
// rt-vk-backend (NEW). One process is one device: argv[1] seeds its window system and what fails. TRACE=1 prints each entry.
#include <pthread.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <vulkan/vulkan_core.h>
#include "pn_engine_config.h"
#include "pn_scheduler.h"
#include "pn_vk_backend.h"

// ---------- The sum ----------
static uint64_t sum = 0xcbf29ce484222325ull, entries;
static int trace;
static void put64(uint64_t v) { for (int i = 0; i < 8; i++) sum = (sum ^ (v >> 8 * i & 255)) * 0x100000001b3ull; if (trace) printf(" %llx", (unsigned long long)v); }
static void call(const char *name) { entries++; if (trace) printf("\n%s", name); for (; *name; name++) sum = (sum ^ (uint8_t)*name) * 0x100000001b3ull; }
static void text(const char *how, const char *format, ...) {
    char line[512]; va_list a; va_start(a, format); vsnprintf(line, sizeof line, format, a); va_end(a);
    call(how); call(line);
}
#define VLOG(...) text("log", __VA_ARGS__)
#define VRED(...) text("red", __VA_ARGS__)
static uint64_t seed;
static uint64_t rnd(uint64_t n) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return seed % n; }
#define H(x) ((uint64_t)(x))

// ---------- The window ----------
typedef struct ANativeWindow { int width, height, held; } ANativeWindow;
typedef struct { VkStructureType sType; const void *pNext; VkFlags flags; ANativeWindow *window; } VkAndroidSurfaceCreateInfoKHR;   // vulkan_android.h
typedef VkResult (*PFN_vkCreateAndroidSurfaceKHR)(VkInstance, const VkAndroidSurfaceCreateInfoKHR *, const VkAllocationCallbacks *, VkSurfaceKHR *);
static int32_t ANativeWindow_getWidth(ANativeWindow *w) { return w->width; }
static int32_t ANativeWindow_getHeight(ANativeWindow *w) { return w->height; }
static void ANativeWindow_release(ANativeWindow *w) { call("release"); put64((uint64_t)w->held--); }
static int32_t rate_answer;
static int set_frame_rate(ANativeWindow *w, float fps, int8_t how) { call("frame rate"); put64((uint64_t)fps); put64((uint64_t)how); return rate_answer; }
static bool no_api_30;
#define RTLD_NOW 2
#define dlopen(name, how) ((void *)1)
#define dlsym(lib, name) (no_api_30 ? NULL : (void *)set_frame_rate)
#define ANATIVEWINDOW_FRAME_RATE_COMPATIBILITY_FIXED_SOURCE 1

// ---------- Vulkan ----------
static uint64_t made_so_far, fail_at[3], handle = 0x100;
static VkResult make(void *out, VkResult failure) {   // the calls numbered fail_at fail
    made_so_far++;
    for (int i = 0; i < 3; i++) if (fail_at[i] == made_so_far) return failure;
    if (out) *(uint64_t *)out = ++handle;
    return VK_SUCCESS;
}
static VkSurfaceCapabilitiesKHR caps; static VkSurfaceFormatKHR formats[80]; static uint32_t nformats; static VkPresentModeKHR modes[20]; static uint32_t nmodes;
static uint32_t nimages; static VkBool32 supported[2]; static uint64_t refresh;
static int lost;   // the next calls that find the surface lost, which only today's code gets over (lost_surfaces)
static VkResult create_surface(VkInstance i, const VkAndroidSurfaceCreateInfoKHR *c, const VkAllocationCallbacks *a, VkSurfaceKHR *o) { call("surface"); put64(H(i)); put64(c->sType); put64(H(c->pNext)); put64(c->flags); put64((uint64_t)c->window->width); return make(o, -1000000001); }
static void destroy_surface(VkInstance i, VkSurfaceKHR s, const VkAllocationCallbacks *a) { call("no surface"); put64(H(i)); put64(H(s)); }
static VkResult surface_support(VkPhysicalDevice p, uint32_t family, VkSurfaceKHR s, VkBool32 *o) { call("support"); put64(H(p)); put64(family); put64(H(s)); *o = supported[family != 3]; return VK_SUCCESS; }
static VkResult surface_caps(VkPhysicalDevice p, VkSurfaceKHR s, VkSurfaceCapabilitiesKHR *o) { call("capabilities"); put64(H(p)); put64(H(s)); *o = caps; if (lost) { lost--; return VK_ERROR_SURFACE_LOST_KHR; } return make(NULL, VK_ERROR_OUT_OF_HOST_MEMORY); }
static VkResult surface_formats(VkPhysicalDevice p, VkSurfaceKHR s, uint32_t *n, VkSurfaceFormatKHR *o) {
    call("formats"); put64(H(p)); put64(H(s)); put64(o ? *n : 0);
    if (!o) { *n = nformats; return VK_SUCCESS; }
    if (*n > nformats) *n = nformats;
    memcpy(o, formats, *n * sizeof *o); return *n < nformats ? VK_INCOMPLETE : VK_SUCCESS;
}
static VkResult surface_modes(VkPhysicalDevice p, VkSurfaceKHR s, uint32_t *n, VkPresentModeKHR *o) {
    call("modes"); put64(H(p)); put64(H(s)); put64(o ? *n : 0);
    VkResult r = make(NULL, VK_ERROR_OUT_OF_HOST_MEMORY); if (r) return r;
    if (!o) { *n = nmodes; return VK_SUCCESS; }
    if (*n > nmodes) *n = nmodes;
    memcpy(o, modes, *n * sizeof *o); return *n < nmodes ? VK_INCOMPLETE : VK_SUCCESS;
}
static uint32_t as_the_c(uint32_t images) { return images < 8 ? images : 8; }   // the C had room for 8, today there is more
static VkResult create_swapchain(VkDevice d, const VkSwapchainCreateInfoKHR *i, const VkAllocationCallbacks *a, VkSwapchainKHR *o) {
    call("swapchain"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(H(i->surface)); put64(as_the_c(i->minImageCount)); put64(i->imageFormat); put64(i->imageColorSpace); put64(i->imageExtent.width); put64(i->imageExtent.height);
    put64(i->imageArrayLayers); put64(i->imageUsage); put64(i->imageSharingMode); put64(i->queueFamilyIndexCount); for (uint32_t f = 0; f < i->queueFamilyIndexCount; f++) put64(i->pQueueFamilyIndices[f]);
    put64(i->preTransform); put64(i->compositeAlpha); put64(i->presentMode); put64(i->clipped); put64(H(i->oldSwapchain));
    return make(o, VK_ERROR_NATIVE_WINDOW_IN_USE_KHR);
}
static void destroy_swapchain(VkDevice d, VkSwapchainKHR s, const VkAllocationCallbacks *a) { call("no swapchain"); put64(H(s)); }
static VkResult swapchain_images(VkDevice d, VkSwapchainKHR s, uint32_t *n, VkImage *o) {
    call("images"); put64(H(s)); put64(as_the_c(*n));
    if (*n > nimages) *n = nimages;
    for (uint32_t i = 0; i < *n; i++) o[i] = (VkImage)(uintptr_t)++handle;
    return *n < nimages ? VK_INCOMPLETE : VK_SUCCESS;
}
static VkResult create_semaphore(VkDevice d, const VkSemaphoreCreateInfo *i, const VkAllocationCallbacks *a, VkSemaphore *o) { call("semaphore"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); *(uint64_t *)o = ++handle; return VK_SUCCESS; }
static void destroy_semaphore(VkDevice d, VkSemaphore s, const VkAllocationCallbacks *a) { call("no semaphore"); put64(H(s)); }
static VkResult create_view(VkDevice d, const VkImageViewCreateInfo *i, const VkAllocationCallbacks *a, VkImageView *o) {
    call("view"); put64(i->sType); put64(H(i->pNext)); put64(i->flags); put64(H(i->image)); put64(i->viewType); put64(i->format); put64(i->components.r); put64(i->components.g); put64(i->components.b); put64(i->components.a);
    put64(i->subresourceRange.aspectMask); put64(i->subresourceRange.baseMipLevel); put64(i->subresourceRange.levelCount); put64(i->subresourceRange.baseArrayLayer); put64(i->subresourceRange.layerCount);
    return make(o, -1);
}
static void destroy_view(VkDevice d, VkImageView v, const VkAllocationCallbacks *a) { call("no view"); put64(H(v)); }
static bool begun;   // the C also waited before the first window, when there was nothing to wait for
static VkResult queue_wait(VkQueue q) { if (begun) { call("queue idle"); put64(H(q)); } return VK_SUCCESS; }
static VkResult refresh_cycle(VkDevice d, VkSwapchainKHR s, VkRefreshCycleDurationGOOGLE *o) { call("refresh"); put64(H(s)); o->refreshDuration = refresh; return make(NULL, VK_ERROR_SURFACE_LOST_KHR); }
// the turned copy's own objects: what is made of them is c_present's business
static bool cannot_turn;
static VkResult quiet(VkDevice d, const void *i, const void *a, uint64_t *o) { *o = 0x99; return cannot_turn ? VK_ERROR_INITIALIZATION_FAILED : VK_SUCCESS; }
static VkResult quiet_pipeline(VkDevice d, VkPipelineCache c, uint32_t n, const VkGraphicsPipelineCreateInfo *i, const VkAllocationCallbacks *a, VkPipeline *o) { *(uint64_t *)o = 0x99; return VK_SUCCESS; }
static VkResult quiet_sets(VkDevice d, const VkDescriptorSetAllocateInfo *i, VkDescriptorSet *o) { for (uint32_t n = 0; n < i->descriptorSetCount; n++) o[n] = (VkDescriptorSet)0x99; return VK_SUCCESS; }
static void quiet_destroy(VkDevice d, uint64_t v, const void *a) {}
static void nothing(void) { abort(); }
static const struct { const char *name; void *f; } known[] = {{"vkCreateAndroidSurfaceKHR", create_surface}, {"vkDestroySurfaceKHR", destroy_surface}, {"vkGetPhysicalDeviceSurfaceSupportKHR", surface_support},
    {"vkGetPhysicalDeviceSurfaceCapabilitiesKHR", surface_caps}, {"vkGetPhysicalDeviceSurfaceFormatsKHR", surface_formats}, {"vkGetPhysicalDeviceSurfacePresentModesKHR", surface_modes},
    {"vkCreateSwapchainKHR", create_swapchain}, {"vkDestroySwapchainKHR", destroy_swapchain}, {"vkGetSwapchainImagesKHR", swapchain_images}, {"vkCreateSemaphore", create_semaphore}, {"vkDestroySemaphore", destroy_semaphore},
    {"vkQueueWaitIdle", queue_wait}, {"vkGetRefreshCycleDurationGOOGLE", refresh_cycle}, {"vkCreateShaderModule", quiet}, {"vkCreatePipelineLayout", quiet}, {"vkDestroyShaderModule", quiet_destroy}, {"vkDestroyPipeline", quiet_destroy}};
enum { OF_INSTANCE = 6 };
static PFN_vkVoidFunction find(const char *name, size_t from, size_t to) {
    for (size_t i = from; i < to; i++) if (!strcmp(name, known[i].name)) return (PFN_vkVoidFunction)known[i].f;
    return from ? (PFN_vkVoidFunction)nothing : NULL;
}
static PFN_vkVoidFunction device_proc(VkDevice d, const char *name) { return find(name, OF_INSTANCE, sizeof known / sizeof *known); }
static PFN_vkVoidFunction instance_proc(VkInstance i, const char *name) { return find(name, 0, OF_INSTANCE); }
static struct {
    PFN_vkCreateAndroidSurfaceKHR vkCreateAndroidSurfaceKHR; PFN_vkDestroySurfaceKHR vkDestroySurfaceKHR; PFN_vkGetPhysicalDeviceSurfaceSupportKHR vkGetPhysicalDeviceSurfaceSupportKHR;
    PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR vkGetPhysicalDeviceSurfaceCapabilitiesKHR; PFN_vkGetPhysicalDeviceSurfaceFormatsKHR vkGetPhysicalDeviceSurfaceFormatsKHR;
    PFN_vkGetPhysicalDeviceSurfacePresentModesKHR vkGetPhysicalDeviceSurfacePresentModesKHR; PFN_vkCreateSwapchainKHR vkCreateSwapchainKHR; PFN_vkDestroySwapchainKHR vkDestroySwapchainKHR;
    PFN_vkGetSwapchainImagesKHR vkGetSwapchainImagesKHR; PFN_vkCreateSemaphore vkCreateSemaphore; PFN_vkDestroySemaphore vkDestroySemaphore; PFN_vkQueueWaitIdle vkQueueWaitIdle;
    PFN_vkGetRefreshCycleDurationGOOGLE vkGetRefreshCycleDurationGOOGLE; PFN_vkCreateImageView vkCreateImageView; PFN_vkDestroyImageView vkDestroyImageView;
    PFN_vkGetDeviceProcAddr vkGetDeviceProcAddr; PFN_vkGetInstanceProcAddr vkGetInstanceProcAddr; void *vkCreateGraphicsPipelines, *vkCmdBeginRendering, *vkCmdEndRendering;
} vk = {create_surface, destroy_surface, surface_support, surface_caps, surface_formats, surface_modes, create_swapchain, destroy_swapchain, swapchain_images, create_semaphore, destroy_semaphore, queue_wait, refresh_cycle, create_view, destroy_view,
        device_proc, instance_proc, quiet_pipeline, nothing, nothing};
static struct { VkInstance inst; VkPhysicalDevice pd; VkDevice dev; VkQueue q, pq; uint32_t qf, pqf; int has_android_surface, display_timing; } V = {(VkInstance)0x10, (VkPhysicalDevice)0x18, (VkDevice)0x20, (VkQueue)0x30, NULL, 3, 3, 1, 1};

// ---------- The replay ----------
static struct PnLiveControls live; static struct PnEngineConfig config;
static struct PnLiveControls *vka_rt_live(void) { return &live; }
static const struct PnEngineConfig *vka_rt_cfg(void) { return &config; }
#define PRES_LIVE() vka_rt_live()
#define PRES_LIVE_BOOL(field, def) (atomic_load(&live.field) ? 1 : 0)
static uint64_t now; static uint64_t now_ns(void) { return now; }
static int framegen, swap_rb, idle_ends = 1; static int nxhost_framegen_enabled(void) { return framegen; }
int vka_swap_rb(void) { return swap_rb; }
static int is_idle; static int vka_queue_idle(void) { if (begun) call("idle"); is_idle = 1; return idle_ends; }
static int fsr_wanted(void) { return PRES_LIVE_BOOL(fsr_enabled, 0); }
static int rot_wanted(void) { return PRES_LIVE_BOOL(pretransform, 1); }
static int drops; static void vka_tex_drop(vka_img *im) { if (!is_idle) abort(); drops++; }   // only once nothing uses them any more
enum { NFRAME = 6, MAXIMG = 8 };
static ANativeWindow *g_win_new, *g_win; static uint64_t g_win_gen, g_win_ack; static pthread_mutex_t g_pmu = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t g_pcv = PTHREAD_COND_INITIALIZER;
static struct { vka_img *held; } g_fr[NFRAME];
static int g_fg_on;
#ifdef NEW
static PnVkbSwapchain g_sc; static PnPresentClock g_clock;
static VkImageView vka_view(vka_img *im, VkFormat f, VkImageViewType t, VkImageAspectFlags a, uint32_t l, uint32_t nl, uint32_t y, uint32_t ny, const VkComponentMapping *m) { abort(); }
static int peanuts_ovl_corner(int slot, int usual) { return usual; }
static const uint32_t vka_rot_vert[] = {1}, vka_rot_frag[] = {2};
#else
static VkSurfaceKHR g_surf; static VkSwapchainKHR g_swap; static VkFormat g_swap_fmt; static int g_swap_mailbox; static VkExtent2D g_ext; static VkImage g_simg[MAXIMG]; static VkSemaphore g_sdone[MAXIMG]; static uint32_t g_nimg;
static uint64_t g_refresh_ns, g_last_desired; static int g_recreate, g_sview_fsr, g_fps_set; static VkSurfaceTransformFlagBitsKHR g_pre = 1; static VkImageView g_sview[MAXIMG]; static unsigned g_refresh_n;
static struct { int state; } g_rot;
static int rot_rotates(VkSurfaceTransformFlagBitsKHR t) { return t == 2 || t == 4 || t == 8; }
static int rot_quarter(VkSurfaceTransformFlagBitsKHR t) { return t == 2 || t == 8; }
static int rot_ready(VkFormat f) {   // its own objects aside
    static VkFormat made;
    if (g_rot.state >= 0 && cannot_turn) g_rot.state = -1;
    if (g_rot.state >= 0 && made && made != f) vka_queue_idle();
    made = f; return g_rot.state >= 0;
}
static void fsr_free(unsigned k) {}
#endif
// ---------- SWAPCHAIN
#ifdef NEW
static void host_log(const char *line) { if (strncmp(line, "present: the rotated copy", 25)) text("log", "%s", line); }
static void host_red(const char *line) { if (!strstr(line, "rotat") && !strstr(line, "turned")) text("red", "%s", line); }
static int host_repeat(void) { return 1; }
static void init(void) {
    static PnVkbTexHost host; static PnVkbTexDevice dev;
    for (size_t i = 0; i < sizeof host / sizeof(void *); i++) ((void **)&host)[i] = (void *)nothing;
    for (size_t i = 0; i < sizeof dev.fns / sizeof(void *); i++) ((void **)&dev.fns)[i] = (void *)nothing;
    host.log = host_log; host.red = host_red; host.red_repeat = host_repeat; host.queue_idle = vka_queue_idle;
    dev.device = V.dev; dev.physical = V.pd; dev.queue_family = V.qf; dev.live = &live;
#define FN(name, f) dev.fns.name = (PnVkbFn)(f)
    FN(create_image_view, create_view); FN(destroy_image_view, destroy_view); FN(create_sampler, quiet); FN(create_set_layout, quiet); FN(create_shader, quiet); FN(create_descriptor_pool, quiet); FN(create_pipeline_layout, quiet); FN(allocate_sets, quiet_sets);
    if (!pn_vkb_tex_init(&host, &dev)) abort();
}
static void suboptimal(void) { if (g_vkp) pn_vkb_swapchain_suboptimal(g_vkp, &g_sc, g_win); }
static void refresh_poll(void) { if (pn_vkb_swapchain_refresh(g_vkp, &g_sc, g_fg_on)) g_clock.last_desired = 0; }
#define g_surf g_sc.surface
#define g_swap g_sc.handle
#define g_recreate g_sc.renew
static void desired(uint64_t at) { g_clock.last_desired = at; }
static void state(void) {
    call("state"); put64(g_sc.surface); put64(g_sc.handle); put64(g_sc.count); put64(g_sc.renew); put64(g_sc.rate.refresh); put64(g_sc.rate.reads); put64((uint64_t)g_sc.rate.fps); put64(g_clock.last_desired); put64((uint64_t)pq_wanted());
    if (!g_sc.handle) return;
    put64((uint64_t)g_sc.format); put64(g_sc.width); put64(g_sc.height); put64(g_sc.turn); put64(g_sc.mailbox); put64(g_sc.fsr); put64(g_sc.own_queue);
    for (uint32_t i = 0; i < g_sc.count; i++) { put64(g_sc.images[i]); put64(g_sc.drawn[i]); put64(g_sc.views[i]); }
}
#else
static void init(void) {}
static void desired(uint64_t at) { g_last_desired = at; }
static void state(void) {
    call("state"); put64(H(g_surf)); put64(H(g_swap)); put64(g_nimg); put64((uint64_t)g_recreate); put64(g_refresh_ns); put64(g_refresh_n); put64((uint64_t)g_fps_set); put64(g_last_desired); put64((uint64_t)pq_wanted());
    if (!g_swap) return;
    put64(g_swap_fmt); put64(g_ext.width); put64(g_ext.height); put64(g_pre); put64((uint64_t)g_swap_mailbox); put64((uint64_t)g_sview_fsr); put64((uint64_t)g_pq_sc);
    for (uint32_t i = 0; i < g_nimg; i++) { put64(H(g_simg[i])); put64(H(g_sdone[i])); put64(H(g_sview[i])); }
}
#endif

// ---------- The lives ----------
static void turn_phone(void) {
    static const VkSurfaceTransformFlagBitsKHR turns[] = {1, 2, 4, 8, 0x100};
    caps.currentTransform = turns[rnd(rnd(8) ? 4 : 5)];
    caps.supportedTransforms = rnd(6) ? 0x1ff : (VkSurfaceTransformFlagsKHR)(rnd(2) ? 1 : caps.currentTransform);
}
static void new_display(void) {
    static const uint32_t sizes[][2] = {{2400, 1080}, {1920, 1080}, {1280, 720}, {3120, 1440}, {1080, 1920}, {640, 480}};
    const uint32_t *s = sizes[rnd(6)]; caps.currentExtent = rnd(8) ? (VkExtent2D){s[1], s[0]} : (VkExtent2D){UINT32_MAX, UINT32_MAX};
    caps.minImageCount = 1 + (uint32_t)rnd(rnd(5) ? 4 : 12); caps.maxImageCount = rnd(2) ? 0 : caps.minImageCount + (uint32_t)rnd(64); nimages = caps.minImageCount < 3 ? 3 : caps.minImageCount; nimages += (uint32_t)rnd(2);
    if (nimages > MAXIMG) nimages = MAXIMG;   // the C had no room for more (lost_surfaces)
    caps.supportedCompositeAlpha = 1 + (VkCompositeAlphaFlagsKHR)rnd(15); caps.supportedUsageFlags = rnd(12) ? 0xff : VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    static const VkFormat some[] = {37, 44, 43, 50, 97, 64, 4}; nformats = (uint32_t)rnd(rnd(12) ? 7 : 80); for (uint32_t i = 0; i < nformats; i++) formats[i] = (VkSurfaceFormatKHR){some[rnd(7)], rnd(5) ? VK_COLOR_SPACE_SRGB_NONLINEAR_KHR : 1000104001};
    nmodes = (uint32_t)rnd(rnd(8) ? 5 : 20); for (uint32_t i = 0; i < nmodes; i++) modes[i] = (VkPresentModeKHR)rnd(rnd(2) ? 4 : 1);
    if (nmodes && rnd(2)) modes[rnd(nmodes)] = VK_PRESENT_MODE_MAILBOX_KHR; else for (uint32_t i = 0; i < nmodes; i++) if (modes[i] == VK_PRESENT_MODE_MAILBOX_KHR) modes[i] = VK_PRESENT_MODE_FIFO_KHR;
    supported[0] = rnd(25) != 0; supported[1] = rnd(4) != 0;
    turn_phone();
}
static void set_refresh(void) { static const uint64_t panels[] = {16666667, 16710000, 8333333, 8450000, 11111111, 6944444, 33333333, 0}; refresh = panels[rnd(8)]; if (refresh) refresh += rnd(9000); }
#ifdef NEW
#define IS(c) do { if (!(c)) { printf("line %d: %s\n", __LINE__, #c); return 1; } } while (0)
static int again(void) { g_recreate = 0; swap_destroy(0); return swap_create(); }
static void on_window(ANativeWindow *w) { w->held++; g_win_new = w; pthread_mutex_lock(&g_pmu); window_take(); pthread_mutex_unlock(&g_pmu); }
static int lost_surfaces(void) {   // what the old C did not do
    static ANativeWindow w = {1920, 1080, 0};
    caps = (VkSurfaceCapabilitiesKHR){.minImageCount = 3, .currentExtent = {1920, 1080}, .supportedTransforms = 1, .currentTransform = 1, .supportedCompositeAlpha = 1, .supportedUsageFlags = 0xff};
    formats[0] = (VkSurfaceFormatKHR){37, 0}; nformats = 1; nimages = MAXIMG + 1; supported[0] = supported[1] = 1;
    on_window(&w);
    IS(g_surf && g_swap && g_sc.count == MAXIMG + 1);   // more than the C had room for
    uint64_t was = g_surf;
    lost = 1; IS(again() && g_surf && g_surf != was && g_swap);   // a new one on the same window
    was = g_surf; lost = 1; IS(swap_create() && g_surf != was && g_swap && g_sc.count == MAXIMG + 1);   // with its swapchain still there
    nimages = PN_VKB_SWAPCHAIN_IMAGES; IS(again() && g_sc.count == PN_VKB_SWAPCHAIN_IMAGES);
    nimages = PN_VKB_SWAPCHAIN_IMAGES + 1; IS(!again() && !g_surf && !g_swap && !g_sc.count);   // one could be acquired that has no place here: none, until there is another window
    nimages = 3; on_window(&w); IS(g_surf && g_swap && g_sc.count == 3);
    lost = 2; IS(!again() && !g_surf && !g_swap && !lost);   // lost again: none, until there is another window
    on_window(&w); IS(g_surf && g_swap);
    puts("lost surfaces: ok");
    return 0;
}
#endif
int main(int argc, char **argv) {
    trace = getenv("TRACE") != NULL;
    uint64_t run = strtoull(argv[1], NULL, 0); seed = (run + 1) * 0x9e3779b97f4a7c15ull;
    pn_live_controls_init(&live); config.present.mailbox = rnd(3) == 0; no_api_30 = rnd(10) == 0; V.display_timing = rnd(5) != 0; swap_rb = rnd(6) == 0; cannot_turn = rnd(8) == 0;
    if (rnd(2)) { V.pq = (VkQueue)0x38; V.pqf = rnd(2) ? 3 : 5; }
    if (run % 3 == 1) for (int i = 0; i < 3; i++) fail_at[i] = 1 + rnd(i ? 2000 : 60);   // a third of the devices fail now and then
    init();
#ifdef NEW
    if (argc > 2) return lost_surfaces();
#endif
    ANativeWindow *windows = mmap((void *)0x10000000, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);   // (a log line names the address)
    now = 1000000000ull * (1 + rnd(1000)); set_refresh(); new_display();
    for (int step = 0; step < 600; step++) {
        begun = begun || step; is_idle = 0; now += rnd(rnd(6) ? 40000000 : 3000000000ull);
        int what = (int)rnd(100);
        if (!step || what < 4) {   // another window, or none
            if (rnd(3)) new_display();
            ANativeWindow *w = !step || rnd(5) ? &windows[step & 1] : NULL;
            if (w) { static const int sides[][2] = {{2400, 1080}, {1920, 1080}, {1280, 720}, {1080, 2400}, {0, 0}, {-22, -22}, {1600, 900}}; const int *s = sides[rnd(7)]; w->width = s[0]; w->height = s[1]; w->held++; }
            begun = step; pthread_mutex_lock(&g_pmu); g_win_new = w; g_win_gen++; window_take(); pthread_mutex_unlock(&g_pmu); call("window"); put64(g_win_ack);
        } else if (what < 8 && g_win) { int s = g_win->width; g_win->width = rnd(3) ? g_win->height : 1600; g_win->height = s; if (rnd(2)) turn_phone(); }
        else if (what < 12) turn_phone();
        else if (what < 14) set_refresh();
        else if (what < 16) atomic_store(&live.pretransform, rnd(3) != 0);
        else if (what < 18) atomic_store(&live.present_queue, rnd(3) != 0);
        else if (what < 20) framegen = (int)rnd(2);
        else if (what < 22) g_fg_on = framegen && rnd(2);
        else if (what < 24) atomic_store(&live.present_frame_rate, rnd(4) != 0);
        else if (what < 26) atomic_store(&live.present_frame_rate_hold_ms, (uint32_t)(rnd(3) ? 5000 : rnd(2) ? 0 : rnd(20000)));
        else if (what < 28) atomic_store(&live.fsr_enabled, rnd(2));
        else if (what < 29) idle_ends = (int)rnd(2);
        else if (what < 30) rate_answer = (int)rnd(2);
        // a present: present_one, as far as it goes about the window
        if (g_surf) {
            if (g_fg_on && !rnd(4)) g_recreate = 1;
            if (!g_swap || g_recreate) { if (g_swap) swap_destroy(0); if (!swap_create()) { state(); continue; } }
            g_fr[step % NFRAME].held = (vka_img *)8;
            if (!rnd(6)) suboptimal();
            if (!rnd(90)) g_recreate = 1;
            if (!rnd(60)) { is_idle = 0; swap_destroy(0); state(); continue; }   // a submission failed
            static const double rates[] = {60, 30, 60, 59.94, 120, 24, 20, 5, 250, 40};
            frame_rate(rnd(30) ? 1 / rates[rnd(rnd(3) ? 2 : 10)] : 0); if (rnd(9)) desired(now); refresh_poll();
            if (g_fg_on || !rnd(5)) for (int more = (int)rnd(260); more--;) refresh_poll();
            for (int more = rnd(8) ? 0 : (int)rnd(330); more--;) refresh_poll();
        }
        call("rates"); int fps; double hz; vka_present_rates(&fps, &hz); put64((uint64_t)fps); uint64_t bits; memcpy(&bits, &hz, 8); put64(bits); put64((uint64_t)drops);
        state();
    }
    printf("%s%llu %llu %016llx\n", trace ? "\n" : "", (unsigned long long)run, (unsigned long long)entries, (unsigned long long)sum);
    return 0;
}
