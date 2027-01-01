// The NVN → Vulkan replay on Android: what the launcher calls (peanuts-docs/development/android/PORTING.md "NVN → Vulkan replay").
#pragma once
#include <stddef.h>   // size_t (nxhost_env_str)
#include <stdint.h>

struct ANativeWindow;
// opt-in guest Vulkan. A WSI call holds its window generation until it returns.
void *vka_guest_import(const char *name);
int vka_guest_enabled(void);
struct ANativeWindow *vka_guest_acquire_window(uint64_t *epoch);
struct ANativeWindow *vka_guest_begin_wsi(uint64_t epoch);
void vka_guest_end_wsi(void);

// Startup pipeline prewarm. Progress is -1 before the phase is decided, 0 after it, or total (high 32 bits) and processed (low 32) while waiting.
void vka_pso_prepare_launch(void);
__attribute__((visibility("default"))) int64_t nxhost_prewarm_progress(void);
__attribute__((visibility("default"))) void nxhost_prewarm_skip(void);   // Play anyway on the Preparing shaders screen (replay_pipelines.rs)
__attribute__((visibility("default"))) void nxhost_prewarm_status(int32_t *out, int count);

// The surface to present to: the launcher calls it from any thread, before or after nxhost_main, again with every new surface (surfaceCreated / surfaceChanged) and with NULL when the
// surface goes (surfaceDestroyed, before it returns). The replay holds its own reference (ANativeWindow_acquire) until the next call. Without a window, presents are counted and dropped
__attribute__((visibility("default"))) void nxhost_set_window(struct ANativeWindow *w);
// Android Display.getPresentationDeadlineNanos queue lead; zero means unavailable. Callable before or after host start.
__attribute__((visibility("default"))) void nxhost_presentation_deadline_set(uint64_t ns);
// No game needed: sets the window, then clears a texture in placed guest memory to a colour through the NVN replay (records, submit, fence), reads two texels back through a
// texture→buffer copy, and presents it for frames frames (the colour goes round the hues every 6 s). Returns 0 when every step worked; the log lines start with "[vk] selftest".
// Also run when NXHOST_VK_SELFTEST=<frames> is set at the first nxhost_set_window, on a thread of its own
__attribute__((visibility("default"))) int nxhost_vk_selftest(struct ANativeWindow *w, int frames);
// The overlay's frame rate (rt-framegen), for the launcher to draw over the game: out[0] game frames presented a second, out[1] images presented a second (with frame generation
// on, the game's and the generated ones), out[2] the game's frame time in ms, out[3] frame generation (0 off, 1 generating, 2 on and not generating, -1 unavailable),
// out[4] images per game frame, out[5] the GPU's busy time a game frame in ms, averaged over recent frames (-1: no GPU timestamps; only computed when n > 5).
// n is out's length (at most 6 are written). 1 = fresh numbers, 0 = no present for 2.5 s (the rates are 0 then)
__attribute__((visibility("default"))) int nxhost_fps(float *out, int n);
// Frame generation (Lossless Scaling's LSFG, vka_framegen.c): on / off, images per game frame (2..4), a target output rate (0 = the fixed multiplier), the optical flow's
// resolution in % of the game's (0 = auto: 100 %), taken from the next frame. The status: 0 off, 1 generating, 2 on and not generating, -1 unavailable; buf gets the reason
__attribute__((visibility("default"))) void nxhost_framegen_set(int on, int multiplier, int target_rate, int flow_pct);
// The in-game panel's settings: nxhost_framegen_set, and kept by live control (rt-vk-backend diag/host/live.rs) so that a DM_LSFG* control line changes only the settings it names
__attribute__((visibility("default"))) void nxhost_framegen_request(int on, int multiplier, int target_rate, int flow_pct);
// A switch as live control sees it (rt-vk-backend diag/host/live.rs: an "env KEY=VALUE" line sets it here, never in the process environment): 1 = set and not empty, out holds it
__attribute__((visibility("default"))) int nxhost_env_str(const char *key, char *out, size_t n);
__attribute__((visibility("default"))) int nxhost_framegen_status(char *buf, int n);
__attribute__((visibility("default"))) int nxhost_framegen_enabled(void);   // requested state, independent of rendering warm-up
// The frame generator running ("lsfg", "zerofg"; "" none yet or none could run), and a choice made in game ("lsfg", "zerofg", "auto"): taken at the next game frame
__attribute__((visibility("default"))) const char *nxhost_framegen_backend(void);
__attribute__((visibility("default"))) void nxhost_framegen_backend_set(const char *name);
// Where the letterboxed picture sits in the window's free space, never scaled or cropped: x 0 = left, 1 = right; y 0 = top, 1 = bottom (as the user sees it); 0.5 = centred,
// the default. Taken from the next present; values outside 0..1 are clamped
__attribute__((visibility("default"))) void nxhost_picture_place(float x, float y);
// The launcher's overlay drawn into each presented image (rt-vk-backend present), so the app's window over the SurfaceView stays still: slot 0 the top-left block (the build tag),
// 1 the top-right one (the frame rate and the other items); px rows of stride bytes, w x h premultiplied RGBA8 pixels (an Android ARGB_8888 bitmap's), copied; px NULL or
// w 0 empties the slot. Taken from the next present. 1 = the present takes it, 0 = it does not (DM_VK_OVERLAY=0, or its image or pipeline failed): the launcher shows it
__attribute__((visibility("default"))) int nxhost_overlay_set(int slot, const void *px, int w, int h, int stride);
// 1 = the present has drawn the overlay (the launcher hides its own views), 0 = not yet, -1 = it does not (the launcher's views show it)
__attribute__((visibility("default"))) int nxhost_overlay_state(void);
// The readiness check (rt-vk-backend diag/host/readiness.rs): what the Vulkan device and driver report, as "key=value" lines in buf (n bytes, at least 64), on the driver the replay would load
// (DM_VK_DRIVER, read at the first call in the process: set it before). Its own instance, no device; callable before nxhost_main. 0 = facts written, 1 = an "error=" line
// says why the facts stop there, -1 = no buffer
__attribute__((visibility("default"))) int nxhost_vk_readiness(char *buf, int n);
// Standalone HAL capability probe (rt-vk-backend diag/host/readiness.rs): emits privacy-safe JSON ("format": "peanuts-hal-probe/1") without calling vka_init(), so Vulkan 1.1/1.2 and
// non-placed devices still emit a complete driver profile. 0 = JSON written, 1 = error JSON written, -1 = invalid buffer
__attribute__((visibility("default"))) int nxhost_vk_hal_probe(char *json_buf, int cap);
// Standalone synthetic conformance suite (rt-vk-backend diag/host/conformance.rs): runs registered scenarios (filtered by id/prefix when filter is non-NULL/non-empty), optionally writes
// "peanuts-conformance/2" JSON (embedding driver_profile) to json_out. 0 = zero failures (skips allowed), >0 = failure count, -1 = error
__attribute__((visibility("default"))) int nxhost_vk_conformance(struct ANativeWindow *w, const char *filter, const char *json_out);
// Standalone Conformance APK entry point (rt-vk-backend diag/host/conformance.rs): applies simulation overrides (ShadowBufferPool, SW BCn decode, no nullDescriptor) before running; returns 0 on pass, nonzero on error, and writes "peanuts-conformance/2" JSON to out_json_path when non-empty.
__attribute__((visibility("default"))) int nxhost_conformance_run(const char *filter, const char *out_json_path,
                                                                  int force_shadow, int force_bcn_fallback, int force_no_null_desc);
