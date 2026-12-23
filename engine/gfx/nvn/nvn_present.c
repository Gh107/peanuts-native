// NVN submit and present: the suspend gate, the window, acquire, present pacing, the frame step and thermal cap, per-frame timing and long-frame logs
#include "nvn_internal.h"
pthread_mutex_t g_sub_mu = PTHREAD_MUTEX_INITIALIZER;

static _Atomic uint64_t g_sub_wall_ns, g_sub_cpu_ns;   // Wall clock / this thread's CPU time for submit (excluding present) (taken away per frame)
static _Atomic uint64_t g_cum_sub_cpu_ns;   // Cumulative CPU time of submit (the "translation" summary row every 300 frames takes the difference: submit CPU per frame)
static _Atomic uint64_t g_nvn_ns;   // Host time spent in submit / present this frame (replay encoding + present), used by the timing instrumentation

// ---------- Lifecycle: dm_gfx_suspend (called before iOS goes to the background; equivalent to Switch suspend) ----------
// on=1: subsequent submits / presents block until on=0; before returning, wait for in-progress submit / present calls to exit and for all in-flight GPU work to complete (iOS requires no GPU work in the background).
static pthread_mutex_t g_susp_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_susp_cv = PTHREAD_COND_INITIALIZER;
static int g_susp, g_inflight_api;
__thread _Atomic int dm_host_work;   // see dm.h (defined here: the graphics unit tests compile this file but not hle_thread.c)
static void gfx_enter(void) { pthread_mutex_lock(&g_susp_mu); while (g_susp) pthread_cond_wait(&g_susp_cv, &g_susp_mu); g_inflight_api++; pthread_mutex_unlock(&g_susp_mu); dm_host_work++; }
static void gfx_leave(void) { dm_host_work--; pthread_mutex_lock(&g_susp_mu); g_inflight_api--; pthread_cond_broadcast(&g_susp_cv); pthread_mutex_unlock(&g_susp_mu); }
void dm_gfx_enter(void) { gfx_enter(); }   // the same gate for the Vulkan layer's submits and presents (engine/gfx/vk)
void dm_gfx_leave(void) { gfx_leave(); }
__attribute__((weak)) void dm_keys_stop(void) {}   // hle_hid.c: drop the remaining DM_KEYS steps (DM_MARK_KEYS_STOP; the graphics unit tests have no scripted input)
void dm_gfx_suspend(int on) {
    pthread_mutex_lock(&g_susp_mu);
    g_susp = on != 0;
    if (on) while (g_inflight_api) pthread_cond_wait(&g_susp_cv, &g_susp_mu);
    else pthread_cond_broadcast(&g_susp_cv);
    pthread_mutex_unlock(&g_susp_mu);
    if (on) { gpb_drain(); LOG("[nvn] graphics suspended: in-flight GPU work drained"); } else LOG("[nvn] graphics resumed");
}
// One submission at a time: the replay keeps one command buffer for the submission in progress (vka_exec.c g_cb). Fire Emblem: Three Houses initializes two queues and
// submits on both from two threads; the second submission arrived while the first was replaying and the host stopped with "submit re-entered" at the ninth frame. NVN orders work on different queues only
// through syncs, so replaying the two queues' submissions in lock order is one valid order.
// The first submission's prepare step (gpb_prepare: the prewarm and the pipeline prebuild) loads shaders and builds pipelines and submits no GPU work, so it runs under the lock but outside the
// graphics gate: inside it, going to the background meanwhile (dm_gfx_suspend, on the main thread) waited for it, minutes on a first start. It stays host work for the guest scheduler. The lock
// comes before the gate: a second submission waiting for it must not count as in flight, or the suspend waits for it while the first waits to enter the closed gate holding the lock
NVN(nvnQueueSubmitCommands, void, NVNqueue *q, int n, const NVNcommandHandle *h) {
    dm_host_mutex_lock(&g_sub_mu);
    dm_host_work++; gpb_prepare(); dm_host_work--;
    gfx_enter();
    uint64_t t0 = now_ns(), c0 = plat_clock_ns(CLOCK_THREAD_CPUTIME_ID);
    ((queue_t *)q)->submits++;
    gpb_queue_activate(((const queue_t *)q)->serial);
    gpb_set_queue_origin_lower_left(((const queue_t *)q)->origin_ll);
    nvn_cap_submit(n, (const uint64_t *)h);   // DM_NVN_CAPTURE (nvn_capture.inc)
    gpb_sub_begin();
    gpb_sub_index((const uint64_t *)h, n);
    for (int i = 0; i < n; i++) { gpb_exec_rest((const uint64_t *)h + i + 1, n - i - 1); gpb_exec((const uint8_t *)h[i]); }
    gpb_exec_rest(NULL, 0);
    gpb_sub_commit();
    nvn_cap_submit_end();
    pthread_mutex_unlock(&g_sub_mu);
    uint64_t dw = now_ns() - t0;
    atomic_fetch_add(&g_nvn_ns, dw); atomic_fetch_add(&g_sub_wall_ns, dw);
    uint64_t dc = plat_clock_ns(CLOCK_THREAD_CPUTIME_ID) - c0;
    atomic_fetch_add(&g_sub_cpu_ns, dc); atomic_fetch_add(&g_cum_sub_cpu_ns, dc);
    gfx_leave();
}

// ---------- Window / present ----------
#define WB(b) ((win_builder_t *)(b))
NVN(nvnWindowBuilderSetDefaults, void, NVNwindowBuilder *b) { NVNdevice *dev = WB(b)->dev; memset(b, 0, sizeof(win_builder_t)); WB(b)->dev = dev; WB(b)->interval = 1; }
NVN(nvnWindowBuilderSetDevice, void, NVNwindowBuilder *b, NVNdevice *d) { WB(b)->dev = d; }
NVN(nvnWindowBuilderSetNativeWindow, void, NVNwindowBuilder *b, NVNnativeWindow w) { WB(b)->native = w; }
NVN(nvnWindowBuilderSetTextures, void, NVNwindowBuilder *b, int n, NVNtexture *const *t) {
    if (n < 0 || n > 4) { LOG("[RED] WindowBuilderSetTextures count %d", n); n = n < 0 ? 0 : 4; }
    WB(b)->ntex = n; for (int i = 0; i < n; i++) WB(b)->tex[i] = t[i];
}
// FPSLocker's interval mode changes the window state as well as presentation pacing.
static int fpslocker_window_interval(void) { const char *e=pn_env_get("DM_FPSLOCKER_INTERVAL"); return e && !strcmp(e,"1"); }
NVN(nvnWindowBuilderSetPresentInterval, void, NVNwindowBuilder *b, int v) { WB(b)->interval = fpslocker_window_interval()?1:v; }
NVN(nvnWindowBuilderGetPresentInterval, int, const NVNwindowBuilder *b) { return ((const win_builder_t *)b)->interval; }   // what SetPresentInterval stored (SetDefaults: 1), which is already 1 when an FPSLocker row owns the interval, as nvnWindowGetPresentInterval answers. Professor Layton and the New World of Steam reads it back before building its window
// a window keeps the origin the device had when it was initialized, for the orientation of its presents, as a queue keeps it for its raster flip
// (nvnQueueInitialize). Brotato (Godot 3.6.1's NVN renderer) initializes its window under NVN's default lower-left origin and switches the device to upper-left right
// after; its draws then follow upper-left and its presents lower-left (bottom row first). Presented by the device's current origin, the logos and the menu were upside
// down on the phone: a present-only flip turned both right, where switching the whole origin turned only the logos (two draws to the window) and not the menu (three).
// The present (vka_present.c) takes it through gpb_set_present_origin_lower_left (nvn_gpu.h; vka_exec.c)
NVN(nvnWindowInitialize, NVNboolean, NVNwindow *w, const NVNwindowBuilder *b) {
    const win_builder_t *s = (const win_builder_t *)b; win_t *o = (win_t *)w;
    memset(o, 0, sizeof *o); o->magic = MAGIC('W', 'I', 'N', 'D'); o->native = s->native; o->ntex = s->ntex; o->interval = fpslocker_window_interval()?1:s->interval;
    memcpy(o->tex, s->tex, sizeof o->tex);
    o->origin_ll = !s->dev || ((const dev_t_ *)s->dev)->origin == NVN_WINDOW_ORIGIN_MODE_LOWER_LEFT;   // window_origin (below)
    LOG("[nvn] WindowInitialize swap chain %d textures, interval %d, first %dx%d format %#x", o->ntex, o->interval,
        o->ntex && o->tex[0] ? (int)CTX(o->tex[0])->d.width : 0, o->ntex && o->tex[0] ? (int)CTX(o->tex[0])->d.height : 0, o->ntex && o->tex[0] ? CTX(o->tex[0])->d.format : 0);
    return 1;
}
NVN(nvnWindowGetPresentInterval, int, const NVNwindow *w) { return fpslocker_window_interval()?1:((const win_t *)w)->interval; }   // Link's Awakening reads it back every frame
NVN(nvnWindowSetPresentInterval, void, NVNwindow *w, int v) {
    if (fpslocker_window_interval()) v=1;
    if (((win_t *)w)->interval != v) { module_t *m = module_of(__builtin_return_address(0));
        LOG("[nvn] the game sets present interval %d → %d (from %s+%#llx)", ((win_t *)w)->interval, v, m ? m->name : "?", m ? (unsigned long long)((uint64_t)__builtin_return_address(0) - (uint64_t)m->base) : 0ULL); }
    ((win_t *)w)->interval = v;
}
NVN(nvnWindowSetCrop, void, NVNwindow *w, int x, int y, int ww, int hh) {
    win_t *o = (win_t *)w; int v[4] = {x, y, ww, hh};
    if (memcmp(o->crop, v, sizeof v)) LOG("[nvn] WindowCrop %d,%d %dx%d", x, y, ww, hh);
    memcpy(o->crop, v, sizeof v);
}
NVN(nvnWindowGetCrop, void, const NVNwindow *w, NVNrectangle *r) {   // Bayonetta 3 reads it back every few frames; before any SetCrop it is the whole first texture, as NVN starts it
    const win_t *o = (const win_t *)w;
    if (o->crop[2] > 0 && o->crop[3] > 0) { r->x = o->crop[0]; r->y = o->crop[1]; r->width = o->crop[2]; r->height = o->crop[3]; return; }
    r->x = r->y = 0; r->width = o->ntex && o->tex[0] ? (int)CTX(o->tex[0])->d.width : 0; r->height = o->ntex && o->tex[0] ? (int)CTX(o->tex[0])->d.height : 0;
}
static void trow(uint64_t f, const char *name, double v);
static void set_time_constraint(uint64_t period_ns);
static double g_rt_period_ms;
static void sleep_until_ns(uint64_t dl);
__attribute__((weak)) void dm_thread_native_wait(int entering);   // hle_thread.c; absent in the graphics unit tests, which have no game threads
static uint64_t present_period(const win_t *o);
static uint64_t rt_period_ns(const win_t *o, uint64_t period);
static int present_itv(const win_t *o);
__attribute__((weak)) uint32_t dm_guest_work_qos(unsigned *count) { if (count) *count = 0; return PLAT_QOS_UNSPECIFIED; }
__attribute__((weak)) void dm_yield_top(char *out, size_t n) { if (n) snprintf(out, n, "-"); }   // hle_thread.c: the threads that yielded most since the last call; none in graphics unit tests
static uint64_t g_frame;
static uint64_t g_acq_wait_ns, g_pq_wait_ns;   // Accumulated display-link wait / wait for the present queue to return inside acquire, recorded per frame at present (there can be several acquires within one frame)
static uint64_t g_fs_start, g_fs_wait;   // frame step (fstep_tick): when the first acquire after a present returned (the frame's start, 0 = none yet), and its pacing wait
uint64_t dm_nvn_frame_count(void) { return g_frame; }
extern uint64_t g_t0_ns;   // Host process start point (main.c; same base as the UIMSG timestamps)
NVN(nvnWindowAcquireTexture, NVNwindowAcquireTextureResult, NVNwindow *w, NVNsync *s, int *idx) {
    win_t *o = (win_t *)w;
    *idx = o->ntex ? o->next++ % o->ntex : 0;
    // Vsync blocks here (real-device NVN: when all textures in the swapchain are waiting for display, wait for the next one to be released), not in present -- the game often calls present while holding a lock
    uint64_t at = *idx < 4 ? o->avail[*idx] : 0, now = dm_detclock_enabled() ? guest_ns() : now_ns(), wait = at > now ? at - now : 0, pace_ns = 0;
    if (!dm_detclock_enabled()) {   // Register the acquire thread as a time-constraint thread (no longer registered only when it "arrived early": it must also declare itself when it is constantly behind in the hot state)
        static uint64_t rt_period; uint64_t period = present_period(o), rtp = rt_period_ns(o, period);
        if (rtp && rt_period != rtp) { rt_period = rtp; set_time_constraint(rtp); }
        uint64_t p0 = now_ns();
        if (wait) sleep_until_ns(at);
        pace_ns = now_ns() - p0;
    } else {   // DM_DETCLOCK_PACE=1 (used by the screenshot gate): while the guest clock advances per frame, each frame's wall clock is no shorter than one step -- frame count and in-game time are deterministic, and the background loading thread has at least one step of wall clock available per frame;
               // When the machine is fully loaded frames only get slower and the background only gets more wall clock, so the picture captured at "the Nth frame after the message" is independent of load
        static int pace = -1; static uint64_t step, last;
        if (pace < 0) { const char *e = pn_env_get("DM_DETCLOCK_PACE"), *d = pn_env_get("DM_DETCLOCK"); step = d ? strtoull(d, 0, 0) : 0; pace = e && atoi(e) && step; }
        if (pace) { if (last && now_ns() < last + step) sleep_until_ns(last + step); last = now_ns(); }
    }
    if (dm_thread_native_wait) dm_thread_native_wait(1);   // the wait below (the present queue's return of this texture) is a native wait too, see sleep_until_ns
    g_acq_wait_ns += wait; trow(g_frame, "@late_ms", wait ? (now_ns() - at) / 1e6 : 0);
    // The previous present of this texture has not yet been processed by the present thread (display cannot keep up, a whole swapchain round behind): wait for it to be returned, then hand it to the game to draw
    uint64_t tk = *idx < 4 ? o->ticket[*idx] : 0;
    if (tk) { uint64_t w0 = now_ns(); gpb_present_wait(tk); g_pq_wait_ns += now_ns() - w0; }
    if (dm_thread_native_wait) dm_thread_native_wait(0);
    if (s) { ((sync_t *)s)->fenced = 2; ((sync_t *)s)->fence = gpb_acquire_fence(*idx < 4 ? o->pfence[*idx] : 0); }   // The swapchain texture becomes available once the graphics layer says (gpb_acquire_fence) (fenced 2: an acquire sync, for the wait ledger)
    if (!g_fs_start) { g_fs_start = now_ns(); g_fs_wait = pace_ns; }   // the frame starts when the first acquire after a present returns: on a display-link tick when on time
    return NVN_WINDOW_ACQUIRE_TEXTURE_RESULT_SUCCESS;
}
// The older API (NVN 53, Super Mario 3D World + Bowser's Fury): the queue waits for the texture on the GPU and no sync object is handed out. The host replays in submission order, so later commands already come after earlier presents; the same as WindowAcquireTexture without a sync object
NVN(nvnQueueAcquireTexture, NVNqueueAcquireTextureResult, NVNqueue *q, NVNwindow *w, int *idx) {
    (void)q; return h_nvnWindowAcquireTexture(w, NULL, idx) == NVN_WINDOW_ACQUIRE_TEXTURE_RESULT_SUCCESS ? (NVNqueueAcquireTextureResult)0 : (NVNqueueAcquireTextureResult)1;
}

// Frame boundary
static void dump_frame(void) {
    static int inited;
    if (!inited) {   // DM_NVN_TSV_CALLS=0 writes only the @ timing rows (pulling files from a real device has a size limit, and the call-count rows take about 2/3)
        inited = 1; const char *e = pn_env_get("DM_NVN_FRAMES"), *c = pn_env_get("DM_NVN_TSV_CALLS");
        pn_nvn_fs_open(e ? strtoull(e, NULL, 10) : 3, !c || atoi(c), pn_env_get("DM_NVN_TSV"));
    }
    if (nvn_counting()) pn_nvn_fs_calls(g_frame, (uint64_t *)&nvn_slot[0].cnt, sizeof *nvn_slot, nvn_names, NVN_NFUNC);
    else if (!g_frame) LOG("[nvn] call counts off (DM_NVN_TSV_CALLS=1 turns them on)");
    g_frame++; cs_dump();
    // Every 300 frames read resident memory and hand it to the graphics layer to print the memory readout line (low frequency, capped). Memory watchdog: when resident memory exceeds the cap, log a failure and exit on its own. On by default only on the Mac host (24 GB: runaway host memory
    // drags the whole machine into a kernel panic, which happened twice with other programs on the same machine), or set for tests with DM_MEM_CAP_GB=<integer>; the player's iOS app has no cap (exiting before the system kills it is pointless and only adds another kind of crash)
    if (g_frame % 300 == 0) { int64_t foot = plat_footprint_bytes();
        if (foot >= 0) { unsigned long long mb = (unsigned long long)((uint64_t)foot >> 20);
            static long cap = -1; if (cap < 0) { const char *e = pn_env_get("DM_MEM_CAP_GB"); cap = e ? atol(e) : DM_MEM_CAP_DEFAULT_GB; }
            if (cap > 0 && mb > (unsigned long long)cap * 1024) { LOG("[RED] memory watchdog: resident %llu MB over the limit of %ld GB (frame %llu), exiting", mb, cap, (unsigned long long)g_frame); _exit(86); } } }
    dm_guest_frame_tick();   // Deterministic guest clock (DM_DETCLOCK, host hle_os.c): each present advances a fixed step; a no-op when not enabled
    dm_cheats_present();   // Atmosphère cheat files (hle_cheats.c): enabled cheats apply once per presented frame; the ~60 Hz idle thread only covers gaps
}
// ---------- What a frame took: crates/rt-nvn/src/frame_stats.rs ----------
static uint64_t g_pres_tk;   // this present's ticket (gpb_present), 0 = it showed nothing
__attribute__((weak)) double dm_brightness_now(void) { return -1; }
uint64_t dm_nvn_sub_cpu_ns(void) { return atomic_load(&g_cum_sub_cpu_ns); }   // Cumulative CPU nanoseconds of submit (excluding present)
int dm_thermal_now(void);   // vka_perf.c
void gpb_frame_extra(uint64_t f, char *out, size_t n);
void gpb_gpu_extra(uint64_t f, char *out, size_t n);
__attribute__((weak)) int dm_guest_wait_take(uint64_t *total_ns, uint64_t *max_ns, uint64_t *sleep_ns, uint64_t *native_ns, char *what, size_t n) { (void)total_ns; (void)max_ns; (void)sleep_ns; (void)native_ns; if (n) what[0] = 0; return 0; }   // (the host's hle_thread.c: this thread's guest waits)
__attribute__((weak)) void dm_fs_time(uint64_t *open_ns, uint64_t *read_ns, uint64_t *read_bytes) { if (open_ns) *open_ns = 0; if (read_ns) *read_ns = 0; if (read_bytes) *read_bytes = 0; }   // (the host's hle_fs.c; graphics unit tests link without it)
__attribute__((weak)) void dm_longframe_note(const char *what) { LOG("[longframe] %s", what); }   // Default (graphics unit tests); the strong definition in the host's diag.c adds scene context and writes perf.txt
extern void gpb_create_ns(uint64_t *lib_ns, uint64_t *pso_ns); extern void gpb_hybrid_stats(uint64_t *draws, uint64_t *made, uint64_t *none); extern uint64_t gpb_upload_bytes(void); extern void gpb_pkg_stats(uint64_t *uploads, uint64_t *reuploads);
int nxhost_fps_limit_get(void) __attribute__((weak));   // the host's frame limit (hle_fpslock.c), 0 without one
// the Android layer's panel-locked pacing (vka_present.c, vka_panel.h): a pacing period in whole refreshes of the panel as
// measured, and its line after the on-screen line. g_pace_nominal / g_pace_tick: the acquire pacer's period on the host's clock and the one it used at the last present
uint64_t vka_panel_tick(uint64_t period_ns);
void vka_panel_line(unsigned long long frame, const double *iv_ms, unsigned n, uint64_t nominal_ns, uint64_t tick_ns);
static uint64_t g_pace_nominal, g_pace_tick;
static void tsummary(uint64_t frame) {
    pn_nvn_fs_timings(frame);
    { void gpb_pso_line(char *, size_t); char pl[1024]; gpb_pso_line(pl, sizeof pl); LOG("[nvn] pipelines up to frame %llu: %s", frame, pl); }
    int64_t foot = plat_footprint_bytes();
    PnNvnFrameHost h = {.target = gpb_fps_target(), .limit = &nxhost_fps_limit_get ? nxhost_fps_limit_get() : 0, .memory = foot >= 0 ? foot / 1048576.0 : -1, .brightness = dm_brightness_now(), .thermal = dm_thermal_now()};
    double times[300]; unsigned n = pn_nvn_fs_shown(frame, &h, times);
    vka_panel_line(frame, times, n, g_pace_nominal, g_pace_tick);   // the panel's period, the pacer's source, on-screen intervals in refreshes
    uint64_t ps, dr; gpb_stats(&ps, &dr); pn_nvn_fs_submits(frame, atomic_load(&g_cum_sub_cpu_ns), dr);
    // the edge-skip and miss counters: the Vulkan replay keeps none, read as 0
    uint64_t up, re, es = 0, fa, pr, miss = 0; gpb_pkg_stats(&up, &re); nvn_dirty_stats(&fa, &pr);
    unsigned cpu_tex = gpb_cpu_tex_count();   // (read before LOG: its arguments are read with stderr's lock held, and this takes the replay's texture lock)
    uint64_t mpf; int mpe; nvn_dirty_mp_fail(&mpf, &mpe);
    LOG("[nvn] packaged textures: first uploads %llu, re-uploads on pool content change %llu, writes beside a texture only (not re-uploaded) %llu; write-protection faults %llu, pages unprotected before host writes %llu; missed %llu (cumulative); CPU-written textures alive %u; mprotect failures %llu (last errno %d)", up, re, es, fa, pr, miss, cpu_tex, (unsigned long long)mpf, mpe);
    vka_tex_follow_line(frame);   // (texture follow, while on or a profile key is)
}
static void trow(uint64_t f, const char *name, double v) {   // a row of DM_NVN_TSV and DM_SLOWFRAME; name: a string constant
    static int slow = -1; if (slow < 0) pn_nvn_fs_setup(slow = pn_env_get("DM_SLOWFRAME") != NULL);
    pn_nvn_fs_row(f, name, v);
}
// Declaration for the time-constraint (real-time) thread: period = present period (Android: the period of the ADPF session the thread joins).
// DM_RT=0 leaves the acquire thread on the standard policy (its QoS only), for power A/B: the real-time declaration is how the performance controller learns the frame deadline, and it may hold the clock up for it
static int rt_on(void) { static int v = -1; if (v < 0) { const char *e = pn_env_get("DM_RT"); v = !(e && !strcmp(e, "0")); if (!v) LOG("[nvn] DM_RT=0: the present thread gets no time-constraint policy (QoS only)"); } return v; }
static void set_time_constraint(uint64_t period_ns) {
    if (!rt_on()) return;
    // Android: the thread joins the replay's ADPF performance hint session at display priority (engine/gfx/vk_android/vka_perf.c)
    void dm_perf_time_constraint(uint64_t period_ns);
    dm_perf_time_constraint(period_ns); g_rt_period_ms = period_ns / 1e6;
    static _Atomic int once; if (!atomic_exchange(&once, 1)) LOG("[nvn] present thread: ADPF performance hint session and display priority in place of the time-constraint policy (period %.3f ms)", period_ns / 1e6);
}
static void sleep_until_ns(uint64_t dl) {   // absolute time on the monotonic clock
    static plat_timebase_t tb; if (!tb.denom) plat_timebase(&tb);
    uint64_t now = now_ns(); if (dl <= now) return;
    // a pacing sleep is a native wait of the game's thread (hle_thread.c dm_thread_native_wait), as an HLE's condition wait is: the thread cannot come back to
    // game code from it while a stop of all threads holds (dm_guest_stop_all), so the stop need not wait the sleep out. Unbracketed, a 30 fps game's 33 ms pacing sleep
    // outlasted the stop's 25 ms bound every time the companion wrote with the game stopped
    if (dm_thread_native_wait) dm_thread_native_wait(1);
    plat_wait_until(plat_abs_time() + (dl - now) * tb.denom / tb.numer);
    if (dm_thread_native_wait) dm_thread_native_wait(0);
}
// Present is fixed at 60 Hz: the adaptive mechanism stepped down at frame 60 in 24/24 real-device logs and never came back up, so for this phase 60 fps is the hard floor.
// DM_PRESENT_HZ=0 (uncapped frame rate) serves only as an explicit performance profiling switch: some of the game's UI logic counts frames (with the same save, uncapped gives
// 4181 SaveIndicatorPanel entries and capped at 60 fps gives 0, which matches the ground truth), so uncapped is a semantically wrong way to run and must not be used as a criterion / cross-check / default. Unit tests set it directly with nvn_present_config
static int g_hz = -1, g_display_mode;
static _Atomic int g_game_itv = 1;   // when pacing by the game's interval, the interval the game currently sets (in game mode 2 = 30 fps; nvn_game_fps reports it to the graphics layer, which sets the display link from it)
void nvn_present_config(int hz, int display_mode) { g_hz = hz; g_display_mode = display_mode; }
static _Atomic uint64_t g_itv2_since;   // start of the game's current run of intervals >= 2 (now_ns; 0 = it is 1 now)
// The frame rate the game itself asks for: 30 in game mode when the present interval has been >= 2 for a full second (the display link follows at 30 Hz, gpb_fps_target), otherwise 60; back to 60 at once when the interval returns to 1. Intervals of 3 or more (20 fps or less) have no matching display-link mode and run at 30.
// The one-second hold: Mario 1.2.1 picks the interval from the previous frame's time (main+0xcfd24), setting 2 for the frame after a slow one and then 1 again (123 times in two minutes on an iPhone). Following that frame by frame would flap the display-link mode;
//   a single interval-2 frame is instead kept on screen for its own period by the display-link callback, and the next acquire waited as many ticks (the Mac host's gpb_link_wait_tick, gone with it), without changing the mode
// Frame step (patch_nso.py FRAME_STEP: Tears of the Kingdom 1.4.3, Breath of the Wild 1.9.0): the game no longer picks an interval. The host hands it each frame's step in whole vsyncs
// (fstep_tick, crates/rt-scheduler/src/frame_step.rs) and presents follow the hold k it decides with it
__attribute__((weak)) uint8_t *dm_fps_state;   // loader.c; graphics unit tests have no loader
__attribute__((weak)) void dm_fps_lock_tick(void) {}   // hle_fpslock.c: engine frame limits in game memory (Monster Hunter Rise); graphics unit tests have no host
static int g_engine_stub = 1;   // the weak dm_fps_lock_engine's answer, for graphics unit tests (t_nvn sets it)
__attribute__((weak)) int dm_fps_lock_engine(void) { return g_engine_stub; }   // hle_fpslock.c: the host writes fps_target into an engine limiter of this main
__attribute__((weak)) void dm_ue_cvar_tick(void) {}   // hle_uecvar.c: Unreal's texture streaming pool (profile ue_texture_pool)
__attribute__((weak)) int dm_movie_playing(void) { return 0; }   // hle_movie.c: a movie's pictures are being handed out; graphics unit tests have no movie decoder
// Thermal cap (iOS): while the device is thermally serious or worse (NSProcessInfo thermalState >= 2) the frame step holds 30 fps, and it goes back to the cap after the device
// has been fair or better for THERMAL_CALM_NS, so it does not flap. At "serious" iOS caps the GPU clock to about a third: Breath of the Wild's vistas (about 3,000 G-buffer draws)
// then took 17-26 ms a frame and dropped a frame in most windows; a steady 30 instead also lets the device cool
// on Android it is opt-in (DM_THERMAL_CAP=1, which the launcher sets for a profile with thermal_cap 1) and holds a frame limit above 30 as well (hle_fpslock.c limit_raw)
#define THERMAL_CALM_NS 30000000000ull
static int thermal_capped(void) {
    // Acquire, present and the display-link configuration can ask on different
    // threads. Serialize the sample and its recovery timer as one transition;
    // take the clock inside the lock so samples cannot arrive out of order.
    static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
    static int on = -1, capped; static uint64_t last, calm_since;
    pthread_mutex_lock(&mu);
    if (on < 0) { const char *e = pn_env_get("DM_THERMAL_CAP"); on = e && *e && strcmp(e, "0") != 0; }   // opt-in on Android (a profile's thermal_cap 1 sets DM_THERMAL_CAP=1; vka_perf.c dm_thermal_now)
    if (on) {
        uint64_t now = now_ns();
        if (now - last >= 1000000000ull) {   // the thermal state is read once a second
            last = now;
            int th = dm_thermal_now();
            if (th >= 2) { calm_since = 0; if (!capped) { capped = 1; LOG("[nvn] thermal state %d: frame rates above 30 (the frame step, a frame limit) hold 30 fps until the device is fair again for %llu s (DM_THERMAL_CAP=0 turns this off)", th, THERMAL_CALM_NS / 1000000000ull); } }   // not only the frame step (hle_fpslock.c limit_raw)
            else if (capped) { if (!calm_since) calm_since = now; else if (now - calm_since >= THERMAL_CALM_NS) { capped = 0; LOG("[nvn] thermal state %d for %llu s: back to the frame rate cap", th, THERMAL_CALM_NS / 1000000000ull); } }
        }
    }
    int result = capped;
    pthread_mutex_unlock(&mu);
    return result;
}
int dm_thermal_capped(void) { return thermal_capped(); }   // hle_fpslock.c limit_raw (a frame limit above 30 holds 30 while capped), the cap status (input_android.c nxhost_fps_cap_status: held for heat)
__attribute__((weak)) int dm_fps_limit_step(void) { return 0; }   // hle_fpslock.c; graphics unit tests have no host
static int fps_step_cap(void) {
    // Elapsed-time hooks pace independently of whole steps.
    if (!dm_fps_state || dm_fps_elapsed_step()) return 0;
    uint32_t b = __atomic_load_n((uint32_t *)dm_fps_state, __ATOMIC_RELAXED); float t; memcpy(&t, &b, sizeof t);
    if (t <= 0) return 0;
    // Movies and a 30 fps target still need thermal samples: heat must reset the
    // calm interval, and cooling during those caps counts towards recovery.
    int thermal = thermal_capped();
    if (dm_movie_playing()) return 30;   // a movie: its player takes a picture per game frame, paced for the Switch's 30 (hle_movie.c)
    // The frame limit held by the frame step (hle_fpslock.c dm_fps_limit_step: 60, 30 or 20; the state page says 30 for 20, the rate the stubs know)
    int c = t <= 30 || thermal ? 30 : 60, l = dm_fps_limit_step();
    return l && l < c ? l : c;
}
static int fstep_on(void) { return fps_step_cap() != 0; }   // the host decides the steps in whole vsyncs
// Engine-native frame limiters have no frame-step state page. Their requested
// cap still governs presentation, even when the profile uses display pacing.
// Without a limiter the host writes (dm_fps_lock_engine) nothing makes the game
// follow the cap, so the game's own present interval stays: a fixed-step game
// presented at a cap it does not step by runs fast or slow.
// The cap can change while the game runs (hle_fpslock.c dm_fps_target_set: the Android launcher's in-game panel, DM_CTL "fps <n>"): it is read again when its generation moves.
// Presentation holds whole vsyncs only (60, 30, 20, 15); 40 and 45 are left to an engine limiter that paces itself, and the game's interval stays.
// An engine floor (sead's dynamic interval controller, hle_fpslock.c MIN_VSYNCS_I32) is not a fixed rate: dm_fps_lock_engine leaves it out and the game's own interval, at or above the floor, stays; so does a framework step count (STEPS_I32, a profile's fps_steps), whose interval the game sets to its steps a frame
__attribute__((weak)) int dm_fps_target(void) { const char *e = pn_env_get("DM_FPS_TARGET"); return e ? atoi(e) : DM_GAME_FPS_TARGET; }   // hle_fpslock.c; graphics unit tests have no host
__attribute__((weak)) int dm_fps_target_gen(void) { return 0; }
__attribute__((weak)) int dm_fps_lock_floor(void) { return 0; }
static int g_present_cap = -1, g_present_gen;
static int fps_present_cap(void) {
    if (dm_fps_state) return fps_step_cap();
    int gen = dm_fps_target_gen();
    if (g_present_cap < 0 || gen != g_present_gen) {
        int t = dm_fps_target(), first = g_present_cap < 0; g_present_gen = gen;
        g_present_cap = t > 0 && t <= 60 && 60 % t == 0 ? t : 0;
        if (g_present_cap && !dm_fps_lock_engine()) {
            if (dm_fps_lock_floor()) LOG("[nvn] present cap %d fps: the game's frame-rate controller holds it (a floor or a step count the host writes, hle_fpslock.c), so presentation follows the interval the game sets", g_present_cap);
            else LOG("[nvn] present cap %d fps not applied: this main has neither a frame step nor an engine frame limit the host writes that fixes the rate, so the game's own present interval stays", g_present_cap);
            g_present_cap = 0;
        } else if (!first) LOG("[nvn] present cap now %d%s", g_present_cap, g_present_cap ? " fps" : " (the game's own interval)");
    }
    return g_present_cap;
}
static PnFrameStep g_fs;   // present thread only
static PnFrameStepGpu g_fg;   // the GPU time at kmin and at the current hold
static _Atomic int g_fs_k;   // the hold presentation follows (0 = not decided yet)
// The display link runs at 30 Hz at a 30 cap, except while the game fixes its own step at 1 (BotW's VFR override)
int nvn_game_fps(void) { int c = fps_present_cap(); if (c) return c == 30 && atomic_load(&g_fs_k) == 1 && fstep_on() ? 60 : c; uint64_t s = atomic_load(&g_itv2_since); return g_hz > 0 && !g_display_mode && s && now_ns() - s >= 1000000000ull ? 30 : 60; }
static void present_cfg(const win_t *o) {
    if (g_hz >= 0) return;
    // The interval mode comes from the game profile (present_interval, default game): whether frames follow the present interval the game sets depends on whether the game's logic counts frames, which differs per game. Environment variables override it, and can override the fixed 60 Hz.
    int scr = gpb_display_hz();
    const char *e = pn_env_get("DM_PRESENT_HZ"); g_hz = e ? atoi(e) : 60;
    if (!g_hz) LOG("[nvn] [WARNING] DM_PRESENT_HZ=0: frame rate uncapped, frame pacing unlike the device, UI logic may drift (for profiling only, not for verdicts / cross-checks)");
    // Cut (intentional deviation from the original game's behavior): with DM_PRESENT_INTERVAL=display the present interval set by the game is not followed and one frame is presented per display-link tick,
    // with a fixed hard floor of 60 fps; the logic stays at 25 ticks, and the client's frame-counted UI logic is unaffected -
    // with the same save and the same input, the UI message streams of the two modes match message by message. Proof (before character select): r9 game / display 60 ×3 / display 120 ×2, 6 groups in total, uicmp consistent
    // (the save indicator is exempted as a timing race), and the timing differences of key messages are within game mode's own noise band; proof after entering a run is still missing, pending action script coverage
    const char *m = pn_env_get("DM_PRESENT_INTERVAL"); g_display_mode = m ? !strcmp(m, "display") : DM_GAME_PRESENT_DISPLAY;
    LOG("[nvn] present tick %d Hz, interval mode %s (%s; present interval set by the game %d; %s)", g_hz, g_display_mode ? "display (one frame per tick, a cut)" : "game (original semantics)",
        m ? "DM_PRESENT_INTERVAL" : "game profile present_interval", o->interval, scr > 0 ? "window, fixed 60 Hz" : "no window, fixed 60 Hz");
}
static int present_itv(const win_t *o) { int c = fps_present_cap(), k = atomic_load(&g_fs_k); return c ? (k && fstep_on() ? k : 60 / c) : g_display_mode ? 1 : o->interval > 0 ? o->interval : 1; }   // vsyncs per frame that presentation follows
static uint64_t present_period(const win_t *o) {
    present_cfg(o);
    int was = atomic_load(&g_game_itv), want = o->interval > 0 ? o->interval : 1;
    if (want != was) {
        atomic_store(&g_game_itv, want);
        if (want < 2) atomic_store(&g_itv2_since, 0);
        else if (was < 2) atomic_store(&g_itv2_since, now_ns() | 1);   // | 1: the start is never 0
    }
    int itv = present_itv(o), hz = g_hz;
    return hz > 0 ? (uint64_t)itv * 1000000000ull / (uint64_t)hz : 0;
}
// The period the acquire thread declares to the scheduler (set_time_constraint): the present period, except that a hold the frame step raised for late frames keeps the cap's deadline.
// Declaring the longer hold let the performance controller move the game to the efficiency cores at half the clock (TOTK on an iPhone: 3.4 → 1.5 GHz and 65% → 5% on performance
// cores within 10 frames of a step to 30), where 60 fps no longer fits and every trial back to it fails. A step the game fixes itself (BotW's VFR override) is declared as it is
static uint64_t rt_period_ns(const win_t *o, uint64_t period) {
    int c = fps_step_cap();
    if (!period || !c || !fstep_on() || __atomic_load_n((uint32_t *)(dm_fps_state + 0x24), __ATOMIC_RELAXED)) return period;
    int kmin = 60 / c;
    return present_itv(o) > kmin ? (uint64_t)kmin * 1000000000ull / (uint64_t)g_hz : period;
}
// Whether late frames may raise the hold above the cap's vsyncs (profile fps_hold, DM_FPS_HOLD=on / off). Off for a game whose updates do not wait for the presents and step
// by the cap whatever the hold (Age of Calamity): holding frames there only paces the screen, and an iPhone lowers the GPU clock to the longer hold, so frames got slower and
// the hold never came back (battle GPU 10 → 41 ms at the same draws, 20 fps at thermal state 0); off, each frame is shown as soon as it is ready
__attribute__((weak)) int dm_fps_hold60(void);   // hle_fpslock.c (weak: the gfx tests link no host): the Android launcher's Hold 60 fps (DM_FPS_HOLD60, live from the in-game panel)
static int fstep_hold(void) {
    static int h = -1, h60 = -1;
    int o = dm_fps_hold60 ? dm_fps_hold60() : 0;
    if (o != h60) { if (h60 >= 0 || o) LOG("[nvn] frame step: hold 60 fps %s: frames %s", o ? "on" : "off", o ? "are shown as soon as they are ready, late time paid back one extra step a frame" : "may be held longer than the cap's vsyncs again"); h60 = o; }
    if (o) return 0;
    if (h < 0) {
        const char *e = pn_env_get("DM_FPS_HOLD"); h = e ? strcmp(e, "off") != 0 : DM_GAME_FPS_HOLD;
        if (!h) LOG("[nvn] frame step: frames are not held longer than the cap's vsyncs (%s)", e ? "DM_FPS_HOLD" : "game profile fps_hold");
    }
    return h;
}
// Once per present, before this frame's period is taken: the time since the previous frame's start (shown) and the frame's cost decide this frame's hold and the next frame's step.
// Cost = max(CPU: the time between the frames' starts without the pacing wait, GPU: the latest finished frame's GPU time), in vsyncs
static void fstep_tick(const win_t *o, int c) {
    static uint64_t prev, t0, v0, fixed_sum, held[PN_FRAME_STEP_MAX + 1]; static int nlog;
    const double v = 1e9 / 60;
    uint64_t st = g_fs_start ? g_fs_start : now_ns(), pw = g_fs_wait; g_fs_start = g_fs_wait = 0;
    double shown = prev ? (st - prev) / v : 0, gpu = 0; prev = st;
    for (uint64_t f = g_frame; f-- > 0 && g_frame - f <= 8;) { double g = gpb_gpu_ms(f); if (g >= 0) { gpu = g * 1e6 / v; break; } }
    double cpu = shown - pw / v, cost = cpu > gpu ? cpu : gpu;
    int kmin = 60 / c, kmax = !fstep_hold() ? kmin : kmin >= 2 ? 2 : PN_FRAME_STEP_MAX, k0 = g_fs.k, kmin0 = g_fs.kmin, probe0 = g_fs.probe;
    int fixed = (int)__atomic_load_n((uint32_t *)(dm_fps_state + 0x24), __ATOMIC_RELAXED);
    uint64_t probes0 = g_fs.probes, failed0 = g_fs.failed;
    int gslow = pn_sched_frame_step_gpu_slowed(&g_fg, gpu, k0 ? k0 : kmin, kmin, probe0) && dm_thermal_now() <= 1;   // not when hot
    int n = pn_sched_frame_step(&g_fs, shown, cost, kmin, kmax, fixed, gslow);
    __atomic_store_n((uint32_t *)(dm_fps_state + 0x20), (uint32_t)n, __ATOMIC_RELAXED); atomic_store(&g_fs_k, g_fs.k);
    held[g_fs.k]++; if (fixed) fixed_sum += (uint64_t)n;   // the stubs count only the host's steps
    static int fixed_was, nfix;
    if (fixed != fixed_was && nfix < 40) { nfix++; if (fixed) LOG("[nvn] frame step: the game fixes its own step at %d vsyncs at present %llu", fixed, (unsigned long long)o->presents); else LOG("[nvn] frame step: the game hands the step back to the host at present %llu", (unsigned long long)o->presents); }
    fixed_was = fixed;
    if (k0 && g_fs.k != k0 && nlog < 40) {
        char why[160], held[48] = ""; int w = snprintf(why, sizeof why, "probe");
        if (gslow) w += snprintf(why + w, sizeof why - w, ", GPU %.2f× its time at hold %d", g_fg.cur / g_fg.ref_at[kmin], kmin);
        if (pn_sched_frame_step_same_cost(&g_fs)) snprintf(why + w, sizeof why - w, ", cost %.2f× the cost that held hold %d", g_fs.ccur / g_fs.cref, kmin);
        if (g_fs.k > k0 && g_fs.cref > 0) snprintf(held, sizeof held, "; hold %d held at %.2f", kmin, g_fs.cref);   // what a probe compares the longer hold's cost with
        LOG("[nvn] frame step: hold %d → %d vsyncs at present %llu (%s; cost %.2f vsyncs, GPU %.2f%s)%s", k0, g_fs.k, (unsigned long long)o->presents,
            fixed ? "the game's own step" : kmin0 > PN_FRAME_STEP_MAX ? "the game's own step ended" : kmin != kmin0 ? "the cap changed" : g_fs.k > k0 ? "3 late frames" : g_fs.probes != probes0 ? why : "trial", cost, gpu, held, ++nlog == 40 ? "; further changes only counted below" : "");
    }
    if (probe0 == PnFrameProbe_Running && g_fs.probe != PnFrameProbe_Running && !fixed && nlog < 40)   // whether the controller raised the clock for the shorter deadline
        LOG("[nvn] frame step: the probe %s at present %llu%s", g_fs.probe == PnFrameProbe_Held ? "held" : "failed", (unsigned long long)o->presents, ++nlog == 40 ? "; further changes only counted below" : "");
    else if (probe0 == PnFrameProbe_Held && g_fs.probe == PnFrameProbe_None && g_fs.failed != failed0 && nlog < 40)
        LOG("[nvn] frame step: the run at hold %d after the probe lasted under %.0f s, counted as a failed probe%s", kmin, PN_FRAME_STEP_HOLD_MAX / 60, ++nlog == 40 ? "; further changes only counted below" : "");
    if (o->presents % 1800 == 0) {   // game time against real time (1.000 = normal speed; lower when a device cannot hold 20 fps or after long stalls)
        uint64_t vs = __atomic_load_n((uint64_t *)(dm_fps_state + 0x30), __ATOMIC_RELAXED) + fixed_sum, t = now_ns();
        if (t0) LOG("[nvn] frame step: game time %.2f s in %.2f s (%.3f of real time); held 1 / 2 / 3 vsyncs %llu / %llu / %llu frames, %llu late, %llu vsyncs paid back, %.0f dropped, %llu up / %llu down (%llu probes, %llu failed trials)",
                    (vs - v0) / 60.0, (t - t0) / 1e9, (vs - v0) / 60.0 / ((t - t0) / 1e9), (unsigned long long)held[1], (unsigned long long)held[2], (unsigned long long)held[3],
                    (unsigned long long)g_fs.late, (unsigned long long)g_fs.paid, g_fs.dropped, (unsigned long long)g_fs.ups, (unsigned long long)g_fs.downs, (unsigned long long)g_fs.probes, (unsigned long long)g_fs.failed);
        t0 = t; v0 = vs; memset(held, 0, sizeof held);
    }
}
// The crop a present shows: the window's own (nvnWindowSetCrop), else the vi layer's (vi::SetLayerCrop, hle_vi.c); on the Switch both become the crop of the buffer queued to the layer.
// Link's Awakening crops only its layer: in handheld mode it draws 1280x720 into its 1920x1080 window textures and crops the layer to that. A layer crop that does not fit the
// texture is reported once and the whole texture shown, as before the layer crop was read here. lc receives the layer crop
void dm_vi_layer_crop(int c[4]);   // hle_vi.c: x, y, w, h the game last cropped its layer to (all 0 = none)
static const int *present_crop(const int win[4], int tw, int th, int lc[4]) {
    if (win[2] || win[3]) return win;   // the window's own crop (present_crop_rect checks it)
    dm_vi_layer_crop(lc);
    if (!lc[2] || !lc[3]) return win;   // no layer crop either: the whole texture
    if (lc[0] + lc[2] > tw || lc[1] + lc[3] > th) {
        static int once; if (!once++) LOG("[RED] vi layer crop %d,%d %dx%d does not fit the window texture %dx%d: the present shows the whole texture", lc[0], lc[1], lc[2], lc[3], tw, th);
        return win;
    }
    return lc;
}
NVN(nvnQueuePresentTexture, void, NVNqueue *q, NVNwindow *w, int idx) {
    (void)q; win_t *o = (win_t *)w; o->presents++;
    if (o->presents == 1 || o->presents == 60 || o->presents == 300) pc_log(o->presents);
    shp_report(o->presents);   // (DM_MEM_FILEBACK; the per-pool lines stop at 8, then every 64th)
    dm_fps_lock_tick(); dm_ue_cvar_tick();
    if (dm_fps_state) __atomic_store_n((uint32_t *)(dm_fps_state + 4), (uint32_t)dm_movie_playing(), __ATOMIC_RELAXED);   // the stubs' copy of the movie state (hle.h)
    int c = fps_step_cap();
    if (dm_fps_state) { static int was; if (c != was) { LOG("[nvn] frame step cap %d → %d fps at present %llu%s", was, c, (unsigned long long)o->presents, c == 30 && was == 60 ? (dm_movie_playing() ? " (movie playing)" : thermal_capped() ? " (thermal state serious)" : "") : ""); was = c; } }
    if (c) fstep_tick(o, c);
    static uint64_t prev_in, prev_out, prev_pass, prev_draw;
    present_cfg(o);
    {
        // Test switch DM_TEST_PRESENT_LAG=every N presents,milliseconds[,presents in a row][;…]: sleep that long before the Nth, 2Nth… present (and the ones after it in the run), imitating an occasional slow frame on a phone (Mario 1.2.1 then sets present interval 2; checks that the display link holds frames by interval),
        // or with a run of 3 a hitch that steps the frame step up ("1,10;1200,30,3": 10 ms more on every frame, and 30 more on three in a row every 1,200). Not set in the product
        static int lag_k = -1, lag_n[4], lag_ms[4], lag_run[4];
        if (lag_k < 0) {
            const char *e = pn_env_get("DM_TEST_PRESENT_LAG"); lag_k = 0;
            while (e && *e && lag_k < 4) {
                int n = 0, ms = 0, r = 1, c = sscanf(e, "%d,%d,%d", &n, &ms, &r);
                if (c < 2 || n <= 0) break;
                lag_n[lag_k] = n; lag_ms[lag_k] = ms; lag_run[lag_k] = c == 3 && r > 1 ? r : 1;
                LOG("DM_TEST_PRESENT_LAG: every %d presents, sleep an extra %d ms (%d presents in a row)", n, ms, lag_run[lag_k]); lag_k++;
                if ((e = strchr(e, ';'))) e++;
            }
        }
        int lag = 0; for (int i = 0; i < lag_k; i++) if (o->presents % (uint64_t)lag_n[i] < (uint64_t)lag_run[i]) lag += lag_ms[i];
        if (lag) usleep((useconds_t)lag * 1000);
    }
    gfx_enter();
    uint64_t t0 = now_ns();
    if (idx >= 0 && idx < o->ntex && idx < 4) {   // enqueue only, return immediately
        const tex_t *t = CTX(o->tex[idx]); int lc[4]; const int *crop = present_crop(o->crop, (int)t->d.width, (int)t->d.height, lc);
        nvn_cap_present(t, crop);   // DM_NVN_CAPTURE (nvn_capture.inc)
        gpb_set_present_origin_lower_left(o->origin_ll);   // the window's own origin (nvnWindowInitialize)
        o->ticket[idx] = gpb_present(t, present_period(o) / 1e9, crop);
        o->pfence[idx] = gpb_last_fence();
        g_pres_tk = o->ticket[idx];
    } else g_pres_tk = 0;
    gfx_leave();
    atomic_fetch_add(&g_nvn_ns, now_ns() - t0);
    uint64_t f = g_frame, ps, dr; gpb_stats(&ps, &dr);
    {   // DM_MARK_DRAWS=<n> (test timing): logs once the first frame with n draws or more, in seconds from process start and on the wall clock, so the time from launch to a scene
        // (a level's first 3D frame: Donkey Kong Bananza's title has 63 draws, its loading screen 6-9, the first level 5,500 and more) reads off the log. The count is the replay's,
        // which on Vulkan can lag the presents and then count several frames' draws at one present (a title frame showed 1,417): the mark wants 5 frames in a row at n or more and
        // stamps the first of them
        static long mark = -1; static int run; static uint64_t run_f; static double run_s; static struct timespec run_w;
        if (mark < 0) { const char *e = pn_env_get("DM_MARK_DRAWS"); mark = e ? atol(e) : 0; }
        if (mark > 0 && prev_draw) {
            if (dr - prev_draw < (uint64_t)mark) run = 0;
            else if (!run++) { run_f = f; run_s = (now_ns() - g_t0_ns) / 1e9; clock_gettime(CLOCK_REALTIME, &run_w); }
            if (run == 5) {
                LOG("[mark] frame %llu: %llu draws (DM_MARK_DRAWS %ld, 5 frames in a row), %.2f s from process start, wall clock %lld.%03ld", (unsigned long long)run_f,
                    (unsigned long long)(dr - prev_draw), mark, run_s, (long long)run_w.tv_sec, run_w.tv_nsec / 1000000);
                mark = 0;
                const char *ks = pn_env_get("DM_MARK_KEYS_STOP"); if (ks && strcmp(ks, "0")) dm_keys_stop();
            }
        }
    }
    if (nvn_real[0] || nvn_real[1]) {   // DM_NVN_PROF: record phase = time of all implemented functions except submit; submit phase = QueueSubmitCommands
        static plat_timebase_t tb; if (!tb.denom) plat_timebase(&tb);
        pn_nvn_fs_prof(g_frame, (uint64_t *)nvn_prof_ticks, nvn_names, NVN_NFUNC, (double)tb.numer / tb.denom);
    }
    if (prev_in) {
        struct rusage ru; getrusage(RUSAGE_SELF, &ru);
        PnNvnFrame n = {.frame = f, .called = t0 - g_t0_ns, .took = t0 - prev_in, .worked = t0 - prev_out, .interval = present_itv(o), .passes = ps - prev_pass, .draws = dr - prev_draw,
            .submit = atomic_exchange(&g_nvn_ns, 0), .sync = atomic_exchange(&g_sync_ns, 0), .acquire = g_acq_wait_ns, .queue = g_pq_wait_ns,
            .submit_wall = atomic_exchange(&g_sub_wall_ns, 0), .submit_cpu = atomic_exchange(&g_sub_cpu_ns, 0), .upload = gpb_upload_ns_take(), .drawable = gpb_drawable_ns_take(),
            .thread = (uint64_t)pthread_self(), .thread_cpu = plat_clock_ns(CLOCK_THREAD_CPUTIME_ID),
            .process_cpu = (uint64_t)(ru.ru_utime.tv_sec + ru.ru_stime.tv_sec) * 1000000000ull + (uint64_t)(ru.ru_utime.tv_usec + ru.ru_stime.tv_usec) * 1000ull,
            .major_faults = (uint64_t)ru.ru_majflt, .minor_faults = (uint64_t)ru.ru_minflt, .upload_bytes = gpb_upload_bytes()};
        uint64_t none; nvn_dirty_stats(&n.write_faults, &none); nvn_dirty_mp_stats(&n.protects, &n.protected_pages, &n.protect_time);
        gpb_pkg_stats(&n.uploads, &n.reuploads); gpb_create_stats(&n.libraries, &n.pipelines); gpb_create_ns(&n.library_time, &n.pipeline_time); gpb_hybrid_stats(&n.hybrid, &none, &none);
        nvn_tex_follow_counts(n.follow); dm_fs_time(&n.open_time, &n.read_time, &n.read_bytes);
        char what[96] = "", replay[700]; gpb_frame_extra(f, replay, sizeof replay); n.replay = replay;
        if (dm_guest_wait_take(&n.waits, &n.longest_wait, &n.sleeps, &n.services, what, sizeof what)) n.waited_for = what;
        n.now = now_ns() - g_t0_ns;
        pn_nvn_fs_frame(&n);
    } else atomic_store(&g_nvn_ns, 0);
    g_acq_wait_ns = g_pq_wait_ns = 0;
    if (f >= 8) {   // GPU time is taken 8 frames late (already completed)
        static int on = -1; if (on < 0) { const char *e = pn_env_get("DM_LONGFRAME"); on = !(e && !strcmp(e, "0")); }
        pn_nvn_fs_gpu(f - 8, gpb_gpu_ms(f - 8), gpb_gpu_extra, on ? dm_longframe_note : NULL);
    }
    prev_in = t0; prev_pass = ps; prev_draw = dr;
    dump_frame();
    { void dm_vi_frame_queued(uint64_t); dm_vi_frame_queued(g_frame); }   // the layer's frame history (hle_vi.c), numbered as GetLatestFrameNumber
    if (pn_nvn_fs_due(g_frame)) tsummary(g_frame);
    gpb_set_frame(g_frame);
    // Real-device semantics: present only enqueues and returns immediately; this frame's display time is scheduled by the pacer, and the texture can be acquired again only at "display time + one period" (blocking in AcquireTexture)
    uint64_t period = present_period(o), now = dm_detclock_enabled() ? guest_ns() : now_ns();
    pn_nvn_fs_present(o->presents, present_itv(o), g_pres_tk);
    // DM_VK_PACE_PANEL: the slots are whole refreshes of the panel as measured, not sixtieths of a second on the host's clock (an AYN Thor's panel runs at
    // 59.83 Hz: the game outran it and waited about 24 ms in an acquire every few seconds). Only when the game may go on changes: the period it is told stays
    g_pace_nominal = period; if (!dm_detclock_enabled()) period = vka_panel_tick(period); g_pace_tick = period;
    PnPresentPace pace = pn_sched_present_pace(o->pace, now, period);
    uint64_t slot = pace.slot;
    o->pace = pace.beat;
    if (idx >= 0 && idx < 4) o->avail[idx] = period ? slot + period : 0;
    static uint64_t prev_slot; if (prev_slot && period) trow(f, "@display_ms", (slot - prev_slot) / 1e6); prev_slot = slot;   // display interval between two adjacent frames on screen (this is the one to look at for dropped frames)
    if (o->presents > 9) {   // the times are taken 8 presents late (the presented callback has arrived by then)
        uint64_t n = o->presents - 8; double at = gpb_presented_time(pn_nvn_fs_ticket(n)), before = gpb_presented_time(pn_nvn_fs_ticket(n - 1));
        pn_nvn_fs_on_screen(f - 8, n, at, before, gpb_fps_target(), g_t0_ns / 1e6);
    }
    if (f >= 8) pn_nvn_fs_judge(f - 8, gpb_has_window(), gpb_fps_target());
    prev_out = now_ns();
}

// Window: number of active swapchain textures (the host rotates through the count given at creation; logged once)
NVN_NOPROTO(nvnWindowBuilderSetNumActiveTextures, void, NVNwindowBuilder *b, int n) { (void)b; ONCE_LOG("WindowBuilderSetNumActiveTextures %d (the host rotates through the SetTextures count)", n); }
NVN_NOPROTO(nvnWindowSetNumActiveTextures, void, NVNwindow *w, int n) { (void)w; ONCE_LOG("WindowSetNumActiveTextures %d (the host rotates through the SetTextures count)", n); }
