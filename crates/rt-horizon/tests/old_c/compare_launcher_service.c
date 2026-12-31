// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/launcher.rs and its parts, with touch_controls.rs, against the C they were ported from (services.h): the launcher's calls in random order, what a game then
// reads of every npad, the touch screen, the applets with a launcher that answers from a thread of its own, and the lifecycle. Both use hid.rs below them. The sensors' thread
// reads a phone of this file's. Built and run by tests/test_services_old_c.py.
#define PN_HAS_RT_SCHEDULER 1
#define OWN_POLL
#define OWN_PHONE
#define OWN_RATES
#include "services.h"
#include "front.h"
#include <math.h>
#include <android/sensor.h>
#define nxhost_input_device_added old_nxhost_input_device_added
#define nxhost_input_device_removed old_nxhost_input_device_removed
#define nxhost_input_device_player old_nxhost_input_device_player
#define nxhost_input_device_first old_nxhost_input_device_first
#define nxhost_input_key old_nxhost_input_key
#define nxhost_input_axes old_nxhost_input_axes
#define nxhost_input_device_setup old_nxhost_input_device_setup
#define nxhost_input_motion old_nxhost_input_motion
#define nxhost_input_touch old_nxhost_input_touch
#define nxhost_input_touch2 old_nxhost_input_touch2
#define nxhost_touch_tune old_nxhost_touch_tune
#define nxhost_touch_invert old_nxhost_touch_invert
#define nxhost_touch_layout old_nxhost_touch_layout
#define nxhost_touch_controls_enable old_nxhost_touch_controls_enable
#define nxhost_touch_controls_state old_nxhost_touch_controls_state
#define nxhost_touch_controls_set old_nxhost_touch_controls_set
#define nxhost_touch_dpad_shape old_nxhost_touch_dpad_shape
#define nxhost_motion_start old_nxhost_motion_start
#define nxhost_motion_stop old_nxhost_motion_stop
#define nxhost_motion_sens old_nxhost_motion_sens
#define nxhost_motion_rotation old_nxhost_motion_rotation
#define nxhost_rumble_callback old_nxhost_rumble_callback
#define nxhost_rumble_route old_nxhost_rumble_route
#define nxhost_text_input_callback old_nxhost_text_input_callback
#define nxhost_user_select_callback old_nxhost_user_select_callback
#define nxhost_ctrl_callback old_nxhost_ctrl_callback
#define nxhost_ctrl_state old_nxhost_ctrl_state
#define nxhost_ctrl_button old_nxhost_ctrl_button
#define nxhost_exec_program_callback old_nxhost_exec_program_callback
#define nxhost_lifecycle old_nxhost_lifecycle
#define nxhost_paused old_nxhost_paused
#define nxhost_trim_memory old_nxhost_trim_memory
#define nxhost_audio_interrupt old_nxhost_audio_interrupt
#define nxhost_audio_route_changed old_nxhost_audio_route_changed
#define nxhost_fps_cap_set old_nxhost_fps_cap_set
#define nxhost_fps_cap_status old_nxhost_fps_cap_status
#define nxhost_input_env_changed old_nxhost_input_env_changed
#define android_text_input old_android_text_input
#define android_user_select old_android_user_select
#define android_controller_support old_android_controller_support
void pn_hal_os_trim(int level); void peanuts_lifecycle(int suspended);
#include "../../../../archive/c-reference/engine/host/android/input_map.c"
#include "../../../../archive/c-reference/engine/host/android/input_android.c"
#undef nxhost_input_device_added
#undef nxhost_input_device_removed
#undef nxhost_input_device_player
#undef nxhost_input_device_first
#undef nxhost_input_key
#undef nxhost_input_axes
#undef nxhost_input_device_setup
#undef nxhost_input_motion
#undef nxhost_input_touch
#undef nxhost_input_touch2
#undef nxhost_touch_tune
#undef nxhost_touch_invert
#undef nxhost_touch_layout
#undef nxhost_touch_controls_enable
#undef nxhost_touch_controls_state
#undef nxhost_touch_controls_set
#undef nxhost_touch_dpad_shape
#undef nxhost_motion_start
#undef nxhost_motion_stop
#undef nxhost_motion_sens
#undef nxhost_motion_rotation
#undef nxhost_rumble_callback
#undef nxhost_rumble_route
#undef nxhost_text_input_callback
#undef nxhost_user_select_callback
#undef nxhost_ctrl_callback
#undef nxhost_ctrl_state
#undef nxhost_ctrl_button
#undef nxhost_exec_program_callback
#undef nxhost_lifecycle
#undef nxhost_paused
#undef nxhost_trim_memory
#undef nxhost_audio_interrupt
#undef nxhost_audio_route_changed
#undef nxhost_fps_cap_set
#undef nxhost_fps_cap_status
#undef nxhost_input_env_changed
#undef android_text_input
#undef android_user_select
#undef android_controller_support
void nxhost_graphics_mode_set(int, int);
extern const hle_force_ent pn_hle_hid_force[41], pn_hle_hid_motion_force[15], pn_hle_hid_screen_force[37];
#define SUPPORT(arg, n) (is_rust ? android_controller_support((const PnJoinArg *)(arg), n) : old_android_controller_support(arg, n))
_Static_assert(sizeof(PnTouchControl) == sizeof(nxhost_touch_control) && offsetof(PnTouchControl, label) == offsetof(nxhost_touch_control, label), "the launcher's controls");
#define EITHER(name) (is_rust ? name : old_##name)

// ---------- The rest of the host ----------
#define NS 1000000ull
dm_game_profile_t g_profile; static module_t mods[1]; module_t *g_mod = mods; int g_nmod; static uint64_t clock_ns = 90000 * NS; static int latency_on;
uint64_t now_ns(void) { return clock_ns; } uint64_t guest_ns(void) { return clock_ns / 2; } uint64_t dm_guest_frame(void) { return 0; }
void *guest_sym(const char *name) { (void)name; abort(); }
int hle_signal_bound_system_event(void *ev) { (void)ev; return 1; } int nvn_game_fps(void) { return 30; } int dm_thermal_capped(void) { return 1; }
bool pn_sched_latency_on(void) { return latency_on; } void pn_sched_latency_poll(uint32_t players, uint64_t now) { (void)players; (void)now; }
void pn_sched_latency_pad(uint32_t s, uint64_t b, int32_t lx, int32_t ly, int32_t rx, int32_t ry, uint64_t now) { TRACE("<latency %u %llx %d %d %d %d %llu>", s, (unsigned long long)b, lx, ly, rx, ry, (unsigned long long)now); }
NOT_HERE(pn_sched_latency_limit) NOT_HERE(pn_sched_limit_next) NOT_HERE(pn_sched_rate_chosen) NOT_HERE(pn_sched_rate_held) NOT_HERE(pn_mem_fb_find_sim_time) NOT_HERE(pn_mem_fb_set_tick)
int32_t pn_sched_rate_limit(int32_t l, int32_t own, bool h, bool one, bool clocked) { (void)own; (void)h; (void)one; (void)clocked; return l; } void gate_obs_set(int id, void (*fn)(uint64_t *regs, int param)) { (void)id; (void)fn; }
void dm_thread_native_wait(int entering) { TRACE("<native wait %d>", entering); } void plat_thread_set_name(const char *name) { (void)name; }
#define TOLD(name) void name(int on) { TRACE("<" #name " %d>", on); }
TOLD(dm_audio_suspend) TOLD(dm_gfx_suspend) TOLD(dm_guest_suspend) TOLD(vka_pso_pause) TOLD(crash_watch_hold) TOLD(peanuts_lifecycle) TOLD(pn_hal_os_trim)
void guest_clock_freeze_for(int reason, int on) { TRACE("<clock %d %d>", reason, on); } void dm_audio_reset(void) { TRACE("<audio reset>"); }

// ---------- The scripts ----------
typedef struct { const char *map, *dead, *anti, *labelled, *log, *motion, *says; int mode; } setup;
#define CALL(table, ret, sym, params, ...) do { static ret (*fn) params; if (!fn) for (size_t i_ = 0; i_ < sizeof table / sizeof *table; i_++) if (!strcmp(table[i_].name, sym)) fn = (ret (*) params)table[i_].fn; fn(__VA_ARGS__); } while (0)
static void begin(int rust, const setup *s) {
    is_rust = rust; pn_hz_app_profile(&(PnAppProfile){.opmode = 1}); env("DM_PAD_MAP", s->map); env("DM_PAD_DEADZONE", s->dead); env("DM_PAD_ANTI_DEADZONE", s->anti); env("DM_PAD_LABELLED", s->labelled); env("DM_TOUCH_LOG", s->log); env("DM_PAD_MOTION", s->motion); nxhost_graphics_mode_set(-1, s->mode);
    CALL(pn_hle_hid_force, void, "_ZN2nn3hid24SetSupportedNpadStyleSetENS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE", (uint32_t), 0x1f);
}
static void look(void) {   // every npad, the touch screen, player 1's sensor and what the launcher draws
    uint32_t ids[9] = {0, 1, 2, 3, 4, 5, 6, 7, 0x20}; PnNpadState s; for (int i = 0; i < 9; i++) {
        if (i == 8) CALL(pn_hle_hid_force, void, "_ZN2nn3hid12GetNpadStateEPNS0_17NpadHandheldStateERKj", (PnNpadState *, const uint32_t *), &s, &ids[i]); else CALL(pn_hle_hid_force, void, "_ZN2nn3hid12GetNpadStateEPNS0_16NpadFullKeyStateERKj", (PnNpadState *, const uint32_t *), &s, &ids[i]);
        if (s.attributes) TRACE(" %d:%llx,%d,%d,%d,%d", i, (unsigned long long)s.buttons, s.lx, s.ly, s.rx, s.ry);
    }
    struct { int64_t n; int32_t count, z; uint32_t t[160]; } t; memset(&t, 0, sizeof t); CALL(pn_hle_hid_screen_force, void, "_ZN2nn3hid19GetTouchScreenStateILm16EEEvPNS0_16TouchScreenStateIXT_EEE", (void *), &t); for (int i = 0; i < t.count; i++) TRACE(" touch %u %u %u", t.t[10 * i + 3], t.t[10 * i + 4], t.t[10 * i + 5]);
    for (uint32_t p = 0; p < 2; p++) { PnSixAxisState m; memset(&m, 0, sizeof m); CALL(pn_hle_hid_motion_force, void, "_ZN2nn3hid21GetSixAxisSensorStateEPNS0_18SixAxisSensorStateERKNS0_19SixAxisSensorHandleE", (PnSixAxisState *, const uint32_t *), &m, &(uint32_t){3 | p << 8}); TRACE(" %.4f,%.4f,%.4f", m.gyro[0], m.gyro[2], m.acc[1]); }
    uint64_t held[30] = {0}; float stick[4]; EITHER(nxhost_touch_controls_state)(held, R(30), stick); for (int i = 0; i < 24; i++) if (held[i]) TRACE(" [%d %llx]", i, (unsigned long long)held[i]); TRACE(" %.4f %.4f %.4f %.4f\n", stick[0], stick[1], stick[2], stick[3]);
}
static const int keys[] = {96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 19, 20, 21, 22, 4, 66}, axes[] = {0, 1, 11, 14, 12, 13, 15, 16, 17, 18, 22, 23, 9};
static const char *const names[] = {"Pad", "Xbox Wireless Controller", "", NULL, "A very long name of a controller, longer than the sixty-three bytes that are kept of it", "Pad\tTab"};
static const char *const maps[] = {NULL, "", "A=B,B=A", "C=L,Z=R,nope=1", "X=none", "L2=A;R2=Y"};
static void launcher(void) {
    int device = R(30) ? R(5) : R(60) - 10;
    switch (R(20)) {
    case 0: TRACE("added %d", EITHER(nxhost_input_device_added)(device, PICK(names), R(3))); break;
    case 1: if (!R(4)) EITHER(nxhost_input_device_removed)(device); break;
    case 2: if (!R(4)) TRACE("first %d", EITHER(nxhost_input_device_first)(device, PICK(names))); TRACE("player %d", EITHER(nxhost_input_device_player)(device)); break;
    case 3: case 4: case 5: case 6: case 7: TRACE("key %d", EITHER(nxhost_input_key)(device, PICK(keys), R(2))); break;
    case 8: case 9: case 10: { int a[4]; float v[4]; int n = 1 + R(4); for (int i = 0; i < n; i++) a[i] = PICK(axes), v[i] = R(4) ? (float)(R(2001) - 1000) / 1000 : 0; TRACE("axes %d", EITHER(nxhost_input_axes)(device, a, v, n)); break; }
    case 11: if (!R(3)) EITHER(nxhost_input_device_setup)(device, PICK(maps), (float)(R(12) - 2) / 10, (float)(R(12) - 2) / 10, (float)R(16) / 10, (float)R(16) / 10, R(5)); break;
    case 12: { float acc[3] = {(float)R(20) - 10, (float)R(20) - 10, 9.8f}, gyro[3] = {(float)R(100) / 50, (float)R(3) / 100, (float)R(100) / 50}; TRACE("motion %d", EITHER(nxhost_input_motion)(device, acc, gyro)); break; }
    default: {
        int action = (int[]){0, 1, 2, 2, 2, 2, 5, 5, 6, 3, 4}[R(R(20) ? 9 : 11)], id = R(4); static float x[4], y[4]; if (action == 2 && R(4)) x[id] += (float)(R(41) - 20) / 1000, y[id] += (float)(R(41) - 20) / 1000; else x[id] = (float)R(1100) / 1050, y[id] = (float)R(1100) / 1050;
        if (R(10)) EITHER(nxhost_input_touch2)(action, id, x[id], y[id], R(3) ? (float)R(200) / 1000 : 0); else EITHER(nxhost_input_touch)(action, id, x[id], y[id]);
    } }
}
static void settings(void) {
    switch (R(9)) {
    case 0: EITHER(nxhost_touch_tune)(R(140) - 20, R(140) - 20, R(2), R(5) - 1, R(400)); break;
    case 1: EITHER(nxhost_touch_invert)(R(5)); break;
    case 2: EITHER(nxhost_touch_layout)((float)R(3) * 900, (float)R(3) * 500, (float)R(3) / 10, (float)R(3) / 10, (float)R(10) / 10, (float)R(10) / 10); break;
    case 3: EITHER(nxhost_touch_controls_enable)(R(4) != 0); break;
    case 4: { nxhost_touch_control c[30]; memset(c, 0, sizeof c); int n = R(3) ? R(9) : R(30); for (int i = 0; i < n; i++) c[i] = (nxhost_touch_control){R(3), R(3) ? 1ull << R(16) : 0xf000, R(3), (float)R(100) / 100, (float)R(100) / 100, (float)(3 + R(20)) / 100, "1234567"}; TRACE("controls %d", is_rust ? nxhost_touch_controls_set(R(6) ? (const PnTouchControl *)c : NULL, n - R(2)) : old_nxhost_touch_controls_set(R(6) ? c : NULL, n - R(2))); break; }
    case 5: TRACE("shape %d", EITHER(nxhost_touch_dpad_shape)(R(12) - 1, (float)R(20) / 10, (float)R(20) / 10, R(2))); break;
    case 6: latency_on = !R(4); if (!R(3)) env("DM_TOUCH_LOG", R(2) ? "1" : NULL), EITHER(nxhost_input_env_changed)(); break;
    case 7: { uint32_t ids[5] = {0, 0x20, 1, 2, 3}; TRACE("supported:"); CALL(pn_hle_hid_force, void, "_ZN2nn3hid22SetSupportedNpadIdTypeEPKjm", (const uint32_t *, uint64_t), ids, (uint64_t)(1 + R(5))); break; }
    default: { uint32_t a = (uint32_t)R(4), b = R(4) ? (uint32_t)R(4) : 0x20; TRACE("assigned:"); if (R(2)) CALL(pn_hle_hid_force, void, "_ZN2nn3hid18SwapNpadAssignmentERKjS2_", (const uint32_t *, const uint32_t *), &a, &b); else CALL(pn_hle_hid_force, void, "_ZN2nn3hid14DisconnectNpadERKj", (const uint32_t *), &a); }
    }
}
static void plays(int rust, const void *a) {
    begin(rust, a); int touch_only = R(3) == 0;
    for (int step = 0; step < 5000; step++) {
        clock_ns += (uint64_t)R(30) * NS; if (!R(400)) clock_ns += 40000 * NS; if (step == 100) EITHER(nxhost_input_env_changed)();
        if (!R(25)) settings(); else if (!touch_only || !R(8)) launcher(); else { int id = R(3); EITHER(nxhost_input_touch2)((int[]){0, 2, 2, 5, 6, 1}[R(6)], id, (float)R(1000) / 1000, (float)R(1000) / 1000, (float)R(100) / 1000); }
        look();
    }
}
// The applets: the launcher's side answers from the thread that asks, and presses keys and the screen's buttons from another
static int shown(void *ctx, const char *t, const char *s, const char *g, const char *i, int most, int least, char *out, int room) { TRACE("<box %d %s|%s|%s|%s %d %d %d>", *(int *)ctx, t, s, g, i, most, least, room); TRACE("%d", EITHER(nxhost_input_key)(1, 96, true)); EITHER(nxhost_input_touch2)(0, 1, 0.935f, 0.55f, 0); look(); snprintf(out, (size_t)room, "typed in the box"); return *(int *)ctx; }
static int picked(void *ctx, const char *const *n, const int *offered, int count, int def) { TRACE("<picker %s %s %d %d %d %d>", n[0], n[1], offered[0], offered[1], count, def); return *(int *)ctx; }
static char state[2000]; static void screen(void) { int n = EITHER(nxhost_ctrl_state)(state, sizeof state); TRACE("%d %s", n, state); n = EITHER(nxhost_ctrl_state)(state, 20); TRACE("%d %s\n", n, state); }
static pthread_t presses; static int how, opened;
static void *press(void *a) {
    (void)a; screen(); static const int L1 = 102, R1 = 103;
    for (int d = 0; d < 2 + how % 3; d++) { EITHER(nxhost_input_key)(d, L1, true); EITHER(nxhost_input_key)(d, R1, true); EITHER(nxhost_input_key)(d, L1, false); EITHER(nxhost_input_key)(d, R1, false); screen(); }
    EITHER(nxhost_input_device_removed)(1); if (how == 13) EITHER(nxhost_input_device_removed)(0), EITHER(nxhost_input_device_removed)(2); screen(); if (how % 4 == 1) EITHER(nxhost_ctrl_button)(2), screen(); if (how % 5 == 2) EITHER(nxhost_ctrl_button)(0); if (how % 5 == 3) EITHER(nxhost_input_key)(0, 96, true);
    EITHER(nxhost_input_key)(0, 97, true); EITHER(nxhost_ctrl_button)(1); EITHER(nxhost_ctrl_button)(0); return NULL;
}
static void screen_shown(void *ctx, int open) { TRACE("<screen %d %d>\n", *(int *)ctx, open); if (open) pthread_create(&presses, NULL, press, NULL), pthread_join(presses, NULL); opened += open; }
static void applets(int rust, const void *a) {
    begin(rust, a); int seven = 7, one = 1, none = 0; char out[32] = "x"; const char *users[] = {"Mario", "Luigi"}; int offered[] = {1, 0}; uint8_t raw[PN_JOIN_ARG_SIZE] = {0};
    TRACE("%d %d %d\n", EITHER(android_text_input)("t", NULL, NULL, NULL, 5, 0, out, 32), EITHER(android_user_select)(users, offered, 2, 1), SUPPORT(raw, NULL));
    EITHER(nxhost_input_device_added)(0, "One", 1); EITHER(nxhost_input_device_added)(1, "Two", 0); EITHER(nxhost_input_key)(0, 100, true); EITHER(nxhost_input_touch)(0, 3, 0.28f, 0.75f); look();
    for (int i = 0; i < 3; i++) { EITHER(nxhost_text_input_callback)(shown, i == 2 ? &none : &seven); TRACE("%d %s\n", EITHER(android_text_input)("Title", "Sub", NULL, "before", 10, 1, out, i ? 32 : 6), out); look(); }
    EITHER(nxhost_text_input_callback)(NULL, NULL); EITHER(nxhost_user_select_callback)(picked, &one); TRACE("%d\n", EITHER(android_user_select)(users, offered, 2, 0)); EITHER(nxhost_user_select_callback)(NULL, NULL); EITHER(nxhost_ctrl_callback)(NULL, NULL); EITHER(nxhost_ctrl_callback)(screen_shown, &seven); screen();
    for (how = 0; how < 24; how++) {
        PnJoinArg arg = pn_hz_join_arg(NULL); arg.min = 1 + how % 3; arg.max = arg.min + how % 2; arg.take_over = how % 7 != 3; arg.single = how == 20; arg.color_on = how & 1; arg.text_on = how >> 1 & 1; for (int p = 0; p < 8; p++) { arg.color[p][0] = (uint8_t)(p * 30); arg.color[p][3] = 255; snprintf(arg.text[p], sizeof arg.text[p], "Player\t%d\n", p); }
        int n = -1; clock_ns += how % 6 == 5 ? 60000 * NS : 900 * NS; if (how == 12) EITHER(nxhost_touch_controls_enable)(false); int r = SUPPORT(&arg, &n); TRACE("answer %d %d\n", r, n); screen(); look();
        if (how == 20) for (int d = 0; d < 40; d++) EITHER(nxhost_input_device_setup)(d, "A=B", 0.2f, -1, 0, 1.2f, d & 3);
        EITHER(nxhost_input_device_added)(1, "Two", 0); EITHER(nxhost_input_key)(2, 99, true); EITHER(nxhost_input_key)(2, 99, false); look();
    }
}
static void lives(int rust, const void *a) {
    begin(rust, a); EITHER(nxhost_input_device_added)(0, "One", 0);
    for (int i = 0; i < 60; i++) {
        if (!R(3)) EITHER(nxhost_input_key)(0, 96, true); switch (R(5)) { case 0: EITHER(nxhost_audio_interrupt)(R(2)); break; case 1: EITHER(nxhost_audio_route_changed)(); EITHER(nxhost_trim_memory)(R(80)); break; default: EITHER(nxhost_lifecycle)(R(7)); }
        TRACE("paused %d", EITHER(nxhost_paused)()); look();
    }
    char s[64]; TRACE("%d %s;", EITHER(nxhost_fps_cap_status)(s, sizeof s), s); g_nmod = 1; strcpy(mods[0].name, "main"); strcpy(mods[0].build_id, "0123456789abcdef0123456789abcdef"); EITHER(nxhost_fps_cap_set)(30); EITHER(nxhost_fps_cap_set)(31); TRACE("%d ", EITHER(nxhost_fps_cap_status)(s, sizeof s)); TRACE("%s;", s); TRACE("%d ", EITHER(nxhost_fps_cap_status)(s, 5)); TRACE("%s", s); EITHER(nxhost_fps_cap_status)(NULL, 0);
}
// The phone: a looper that hands out what its sensors measured since the last time, their clock behind the host's now and then, and shakes
typedef struct { const char *motion, *phone, *shake, *says; int accelerometer, gyroscope; } phone; static const phone *held; static atomic_int polls; static int waiting; static uint64_t sensor_lag;
int __real_clock_gettime(clockid_t c, struct timespec *t); int __wrap_clock_gettime(clockid_t c, struct timespec *t) { if (c != CLOCK_BOOTTIME) return __real_clock_gettime(c, t); uint64_t b = clock_ns + 777 * NS; *t = (struct timespec){(time_t)(b / 1000000000u), (long)(b % 1000000000u)}; return 0; }
static char thing[4]; ALooper *ALooper_prepare(int opts) { TRACE("<looper %d>", opts); return (ALooper *)&thing[0]; } void ALooper_wake(ALooper *l) { (void)l; }
int ALooper_pollOnce(int ms, int *fd, int *events, void **data) {
    (void)fd; (void)events; (void)data; if (polls >= 4000) { usleep(1000); return -1; } if (!polls) TRACE("<poll %d>", ms); look();
    if (!R(300)) EITHER(nxhost_motion_rotation)(R(5)); if (!R(500)) EITHER(nxhost_motion_sens)((float)R(4) / 2); if (!R(300)) sensor_lag = R(2) ? 0 : (uint64_t)R(13000) * NS; clock_ns += (uint64_t)(R(20) ? 5 : R(600)) * NS; waiting = 1 + R(2); polls++; return 1;
}
ASensorManager *ASensorManager_getInstanceForPackage(const char *p) { TRACE("<sensors of %s>", p); return (ASensorManager *)&thing[1]; } ASensor const *ASensorManager_getDefaultSensor(ASensorManager *m, int type) { (void)m; return (type == 1 ? held->accelerometer : held->gyroscope) ? (ASensor *)&thing[type == 1 ? 2 : 3] : NULL; }
ASensorEventQueue *ASensorManager_createEventQueue(ASensorManager *m, ALooper *l, int id, void *cb, void *data) { TRACE("<queue %d %d %d>", id, cb != NULL, data != NULL); return m && l ? (ASensorEventQueue *)&thing[0] : NULL; } int ASensorManager_destroyEventQueue(ASensorManager *m, ASensorEventQueue *q) { TRACE("<queue gone %d %d>", m != NULL, q != NULL); return 0; }
int ASensorEventQueue_registerSensor(ASensorEventQueue *q, ASensor const *s, int32_t period, int64_t latency) { (void)q; TRACE("<on %d %d %lld>", (int)((const char *)s - thing), period, (long long)latency); return 0; } int ASensorEventQueue_disableSensor(ASensorEventQueue *q, ASensor const *s) { (void)q; TRACE("<off %d>", (int)((const char *)s - thing)); return 0; }
ssize_t ASensorEventQueue_getEvents(ASensorEventQueue *q, ASensorEvent *e, size_t n) {
    (void)q; if (!waiting) return polls % 2 ? 0 : -11; waiting--; size_t count = 1 + (size_t)R(R(9) ? 4 : 32); if (count > n) abort(); memset(e, 0, n * sizeof *e);
    for (size_t i = 0; i < count; i++) {
        int turn = held->gyroscope && !held->phone && R(2); e[i].type = turn ? 4 : R(50) ? 1 : 2; e[i].timestamp = (int64_t)(clock_ns + 777 * NS - (R(80) ? sensor_lag + (uint64_t)(count - i) * 2 * NS : 0)) + (R(90) ? 0 : 50000000);
        for (int k = 0; k < 3; k++) e[i].data[k] = turn ? (float)(R(400) - 200) / 100 : (float)(R(60) - 30) / 10 * (R(15) ? 1 : 9) + (k == 2 ? 9.8f : 0);
    }
    return (ssize_t)count;
}
static void sensors(int rust, const void *a) {
    held = a; begin(rust, &(setup){.mode = 1}); env("DM_MOTION", held->motion); env("DM_PHONE_MOTION", held->phone); env("DM_SHAKE_G", held->shake);
    for (int again = 0; again < 2; again++) { polls = 0; bool on = EITHER(nxhost_motion_start)(); for (int i = 0; i < (held->accelerometer ? 20000 : 50) && polls < 4000; i++) usleep(1000); usleep(5000); on &= EITHER(nxhost_motion_start)(); EITHER(nxhost_motion_stop)(); EITHER(nxhost_motion_stop)(); TRACE("on %d", on); look(); }
}
static void rumbles(void *ctx, int p, float i, float s) { (void)ctx; TRACE("<rumble %d %.4f %.4f>\n", p, i, s); }
static void motors(int rust, const void *a) {
    begin(rust, a); env("DM_RUMBLE_GAIN", "1.5"); EITHER(nxhost_rumble_callback)(rumbles, NULL); EITHER(nxhost_rumble_route)(0, true); EITHER(nxhost_rumble_route)(1, true);
    for (int i = 0; i < 40; i++) { PnVibrationUpdate u[2] = {{R(3), R(2), {(float)R(10) / 10, 160, (float)R(10) / 10, 320}}, {0, R(2), {(float)R(3) / 10, 80, 0, 320}}}; dm_haptics_send(u, 1 + R(2)); usleep(40000); }   // (its thread must have told the launcher: a busy computer)
}
int main(void) {
    static const setup every[] = {{.mode = 1, .says = "is player"}, {.mode = 0, .map = "A=B,B=A,X=Y,junk", .log = "1", .says = "is not <Android button>=<Switch button> (names"}, {.mode = 1, .dead = "0.3", .anti = "0.1,0.95", .labelled = "2", .says = "A and B by label"}, {.mode = 0, .anti = "0.2", .map = "C=L,Z=R", .motion = "0", .says = "DM_PAD_ANTI_DEADZONE=0.200,0.200"}, {.mode = 1, .anti = "x", .log = "1", .map = "nothing", .says = "on-screen controls hold"}, {.mode = 0, .says = "the game swaps players"}};
    for (int seed = 0; seed < 4; seed++) for (size_t i = 0; i < sizeof every / sizeof *every; i++) rng += i * 977 + (unsigned)seed, same_trace("the launcher", plays, &every[i], seed ? "" : every[i].says, 0);
    for (int i = 0; i < 3; i++) same_trace("applets", applets, &every[i], "joins as player", 0); for (int i = 0; i < 4; i++) { static const phone phones[] = {{.accelerometer = 1, .gyroscope = 1, .says = "samples are stamped"}, {.accelerometer = 1, .gyroscope = 1, .shake = "3", .says = "has caught up"}, {.accelerometer = 1, .gyroscope = 1, .phone = "0", .says = "gyroscope off by"}, {.gyroscope = 1, .says = "no phone motion"}}; same_trace("sensors", sensors, &phones[i], phones[i].says, 0); }
    same_trace("lifecycle", lives, &every[0], "the game waits for a tap", 0); same_trace_of_threads("rumble", motors, &every[0], "<rumble", 0);
    return done("launcher");
}
