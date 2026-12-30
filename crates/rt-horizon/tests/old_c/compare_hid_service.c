// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/hid.rs and its parts against the C they were ported from (services.h): every hook, the front end's calls and the companion's in random order on a clock of
// the test's own, scripted input at the reads of its frames and by its thread, a recording and its file, and the lines of DM_CTL. Built with hid_front.c and run by tests/test_services_old_c.py.
#define PN_HAS_RT_SCHEDULER 1
#define OWN_POLL
#include "services.h"
#include <fcntl.h>
#define dm_input_set old_dm_input_set
#define dm_pad_set_player old_dm_pad_set_player
#define dm_companion_pad_set old_dm_companion_pad_set
#define dm_keys_stop old_dm_keys_stop
#define hid_keys_init old_hid_keys_init
#define hle_hid_connected_npad old_hle_hid_connected_npad
#define dm_hid_opmode_changed old_dm_hid_opmode_changed
#define dm_pad_players old_dm_pad_players
#define dm_pad_usable old_dm_pad_usable
#define dm_pad_usable_callback old_dm_pad_usable_callback
#define dm_pad_assign_callback old_dm_pad_assign_callback
#define dm_pad_gate old_dm_pad_gate
#define dm_pad_raw old_dm_pad_raw
#define dm_motion_sens old_dm_motion_sens
#define dm_motion_set old_dm_motion_set
#define dm_motion_set_switch_at old_dm_motion_set_switch_at
#define dm_motion_clear old_dm_motion_clear
#include "../../../../archive/c-reference/engine/host/hle_hid.c"
#undef dm_input_set
#undef dm_pad_set_player
#undef dm_companion_pad_set
#undef dm_keys_stop
#undef hid_keys_init
#undef hle_hid_connected_npad
#undef dm_pad_players
#undef dm_pad_usable
#undef dm_pad_usable_callback
#undef dm_pad_assign_callback
#undef dm_pad_gate
#undef dm_pad_raw
#undef dm_motion_sens
#undef dm_motion_set
#undef dm_motion_set_switch_at
#undef dm_motion_clear
void dm_input_set(uint64_t, int32_t, int32_t, int32_t, int32_t), dm_pad_set_player(int, uint64_t, int32_t, int32_t, int32_t, int32_t), dm_companion_pad_set(uint64_t, int32_t, int32_t, int32_t, int32_t), dm_keys_stop(void), hid_keys_init(void);
void dm_pad_players(uint32_t), dm_pad_usable_callback(void (*)(void)), dm_pad_assign_callback(void (*)(int, int, int)), dm_pad_raw(uint32_t *, uint64_t *, int32_t *), dm_motion_sens(float), dm_motion_set(int, const float *, const float *), dm_motion_set_switch_at(int, const float *, const float *, uint64_t), dm_motion_clear(int);
uint32_t dm_pad_usable(void), hle_hid_connected_npad(void); extern void (*_Atomic dm_pad_gate)(int, uint64_t *, int32_t *); void nxhost_graphics_mode_set(int scale, int m);
extern const hle_force_ent pn_hle_hid_force[41], pn_hle_hid_motion_force[15], pn_hle_hid_vibration_force[11], pn_hle_hid_screen_force[37], pn_hle_hid_absent_force[63]; extern int front_answer, front_joined;
#define EITHER(name) (is_rust ? name : old_##name)

// ---------- The rest of the host ----------
#define NS 1000000ull
module_t *g_mod; int g_nmod; dm_game_profile_t g_profile; static module_t mods[1]; static uint8_t image[0x100] __attribute__((aligned(16))), events[12][0x80], buf[0x4000] __attribute__((aligned(16)));
static uint64_t clock_ns = 7000 * NS, frame; static int latency_on, real_clock;
uint64_t now_ns(void) { if (real_clock) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; } return clock_ns; }
int __real_clock_gettime(clockid_t c, struct timespec *t); int __wrap_clock_gettime(clockid_t c, struct timespec *t) { if (real_clock) return __real_clock_gettime(c, t); t->tv_sec = (time_t)(clock_ns / 1000000000); t->tv_nsec = (long)(clock_ns % 1000000000); return 0; }
uint64_t guest_ns(void) { return clock_ns / 2; } uint64_t dm_guest_frame(void) { return __atomic_load_n(&frame, __ATOMIC_SEQ_CST); }
void *guest_sym(const char *name) { (void)name; abort(); }
static int event(const void *p) { return (int)(((const uint8_t *)p - events[0]) / 0x80); }
void hle_bind_system_event(void *e, int clear) { TRACE("<bind e%d %d>", event(e), clear); } void hle_signal_system_event(void *e) { TRACE("<signal e%d>", event(e)); } int hle_signal_bound_system_event(void *e) { TRACE("<signal bound e%d>", event(e)); return 1; }
bool pn_sched_latency_on(void) { return latency_on; } void pn_sched_latency_pad(uint32_t p, uint64_t b, int32_t lx, int32_t ly, int32_t rx, int32_t ry, uint64_t t) { (void)p; (void)b; (void)lx; (void)ly; (void)rx; (void)ry; (void)t; } void pn_sched_latency_poll(uint32_t players, uint64_t now) { TRACE("<poll %x %llu>", players, (unsigned long long)now); }
int plat_mem_read(uint64_t a, void *out, size_t n) { uint64_t lo = (uint64_t)(uintptr_t)image; if (a < lo || n > sizeof image || a > lo + sizeof image - n) return -1; memcpy(out, (void *)(uintptr_t)a, n); return 0; }
void dm_guest_write_prepare(void *p, size_t n) { TRACE("<write %d %zu>", (int)((uint8_t *)p - image), n); }
void crash_dump_now(const char *why) { TRACE("<%s>\n", why); } void dm_gfx_shot_at(long n, const char *path) { TRACE("<shot %ld %s>\n", n, path); } void dm_gfx_ctl_env(const char *k, const char *v) { TRACE("<env %s=%s>\n", k, v); } int dm_gfx_ctl(const char *line) { int its = !strncmp(line, "capture", 7); if (its) TRACE("<%s>\n", line); return its; }
// DM_CTL's lines into the game's memory are fps_lock/console.rs's (compare_fps_lock_service.c): here only that they are asked with the same numbers
void dm_ctl_cvar_f32(uint64_t off, float v) { uint64_t at; memcpy(&at, image + off + 0x10, 8); for (int i = 0; i < 2; i++) dm_guest_write_prepare((void *)(uintptr_t)(at + 4 * i), 4), memcpy((void *)(uintptr_t)(at + 4 * i), &v, 4); LOG("DM_CTL: cvarf main+%#llx = %g (both copies at %#llx)", (unsigned long long)off, v, (unsigned long long)at); }
void dm_ctl_cvar_i32(uint64_t off, int32_t v) { uint64_t at; memcpy(&at, image + off + 0x10, 8); for (int i = 0; i < 2; i++) dm_guest_write_prepare((void *)(uintptr_t)(at + 4 * i), 4), memcpy((void *)(uintptr_t)(at + 4 * i), &v, 4); LOG("DM_CTL: cvari main+%#llx = %d (both copies at %#llx)", (unsigned long long)off, v, (unsigned long long)at); }
void dm_ctl_peek(uint64_t a, int n) { if (n > 0) LOG("DM_CTL: peek %#llx: not readable", (unsigned long long)a); }
void dm_ctl_memdump(uint64_t a, uint64_t n, const char *path) { fclose(fopen(path, "wb")); LOG("DM_CTL: memdump %#llx: 0 of %llu bytes → %s", (unsigned long long)a, (unsigned long long)n, path); }

// ---------- The scripts ----------
typedef struct { int mode; const char *axes, *sens, *phone, *off, *rumble, *sign, *says; } setup;
#define CALL(ret, name, params) ((ret (*) params)hook(name))
// (the operation mode itself is oe.rs's on both sides, which tells the Rust's controllers of a change: the C's are told after it)
static int quiet; static void mode(int m) { quiet = !is_rust; nxhost_graphics_mode_set(-1, m); quiet = 0; static int was = -1; if (!is_rust && was != m && (was >= 0 || m != 1)) old_dm_hid_opmode_changed(); was = m; }
static void sink(dm_haptic_state s) { if (!quiet) TRACE("<motors %d %.3f %.1f %.3f %.1f>", s.player, s.motor[0].amplitude_low, s.motor[0].frequency_low, s.motor[1].amplitude_high, s.motor[1].frequency_high); }
static void usable(void) { TRACE("<usable %x>", EITHER(dm_pad_usable)()); } static void assigned(int op, int a, int b) { TRACE("<assign %d %d %d>", op, a, b); }
static void gate(int slot, uint64_t *b, int32_t *axes) { TRACE("<gate %d %llx>", slot, (unsigned long long)*b); if (slot & 1) *b = 0, axes[0] = 5; axes[3] ^= 1; }
static void begin(int rust, const setup *s) {
    is_rust = rust; pn_hz_app_profile(&(PnAppProfile){.opmode = 1}); env("DM_MOTION_AXES", s->axes); env("DM_MOTION_SENS", s->sens); env("DM_PHONE_MOTION", s->phone); env("DM_MOTION", s->off); env("DM_MOTION_LOG", s->axes ? "1" : NULL); env("DM_MOTION_ACC_SIGN", s->sign); env("DM_RUMBLE_LOG", s->rumble);
    dm_haptics_init(sink, 1); mode(s->mode);
}
static int is(const char *name, const char *part) { return strstr(name, part) != NULL; }
static uint32_t ids[4]; static float f3[2][3]; static dm_vibration values[4]; static uint32_t handles[4];
static uint32_t some_id(void) { return R(3) ? (uint32_t)R(3) : (uint32_t[]){0x20, 0x20, 3, 7, 8, 0x10, 0xffffffff}[R(7)]; }
static int32_t stick(void) { return R(3) ? R(65536) - 32768 : 0; }
static uint64_t buttons(void) { return R(3) ? 1ull << R(16) : R(4) ? 0 : (rnd() & 0xffff) | (R(3) ? 0 : DM_BTN_SHAKE); }
static uint32_t handle(void) { return (uint32_t[]){3, 3, 4, 4, 6, 7, 5, 9}[R(8)] | some_id() << 8 | (uint32_t)R(2) << 16 | (R(20) ? 0 : 1u << 24); }
static void front(void) {
    int p = R(20) ? R(4) : R(12) - 2; uint64_t b = buttons(); int32_t v[4] = {stick(), stick(), stick(), stick()}; for (int i = 0; i < 6; i++) f3[i / 3][i % 3] = (float)(R(400) - 200) / 100;
    switch (R(16)) {
    case 0: case 1: case 2: EITHER(dm_input_set)(b, v[0], v[1], v[2], v[3]); break;
    case 3: case 4: case 5: EITHER(dm_pad_set_player)(p, b, v[0], v[1], v[2], v[3]); break;
    case 6: EITHER(dm_companion_pad_set)(b, v[0], v[1], v[2], v[3]); break;
    case 7: if (!R(3)) { TRACE("players:"); EITHER(dm_pad_players)((uint32_t)R(R(2) ? 4 : 256)); } break;
    case 8: EITHER(dm_motion_set)(p, f3[0], f3[1]); break;
    case 9: EITHER(dm_motion_set_switch_at)(R(4) ? 0 : p, f3[0], f3[1], R(2) ? 0 : clock_ns - (uint64_t)R(400) * NS); break;
    case 10: if (!R(3)) EITHER(dm_motion_clear)(p); if (!R(20)) EITHER(dm_motion_sens)((float)R(30) / 10); break;
    case 11: { dm_touch t[4]; int n = R(5); for (int i = 0; i < n; i++) t[i] = (dm_touch){(uint32_t)i, (float)R(1000) / 1000, (float)R(1000) / 1000}; dm_touch_set(t, n); break; }
    case 12: { uint32_t npad = 9; uint64_t held = 9; int32_t a[4] = {9, 9, 9, 9}; EITHER(dm_pad_raw)(R(9) ? &npad : NULL, &held, R(9) ? a : NULL); TRACE("raw %x %llx %d %d %d %d, %x %x", npad, (unsigned long long)held, a[0], a[1], a[2], a[3], EITHER(dm_pad_usable)(), EITHER(hle_hid_connected_npad)()); break; }
    case 13: if (!R(6)) { TRACE("mode:"); mode(R(2)); } break;
    case 14: dm_haptics_route(R(3), R(4) != 0); break;
    default: latency_on = !R(6); if (!R(30)) { TRACE("callbacks:"); EITHER(dm_pad_usable_callback)(R(4) ? usable : NULL); EITHER(dm_pad_assign_callback)(R(4) ? assigned : NULL); } if (!R(200)) atomic_store(is_rust ? &dm_pad_gate : &old_dm_pad_gate, gate); front_answer = R(4) - 2; front_joined = R(4);
    }
}
static void every_call(int rust, const void *a) {
    begin(rust, a); static int8_t arg[0x430];
    for (int step = 0; step < 24000; step++) {
        clock_ns += R(3) ? (uint64_t)R(3) * NS : (uint64_t)R(40) * NS; if (!R(3000)) clock_ns += 6000 * NS; if (!R(2)) { front(); TRACE("\n"); continue; }
        int k = R(3) ? R(old_count) : R(60); const char *n = old_hooks[k].name; for (int i = 0; i < 4; i++) ids[i] = R(12) == 9 ? 9 : some_id(), handles[i] = handle(), values[i] = (dm_vibration){(float)R(11) / 10, 160, (float)R(12) / 10, 320};
        uint64_t x[5] = {(uint64_t)(uintptr_t)buf, (uint64_t)R(17), (uint64_t)(uintptr_t)&ids[0], (uint64_t)(uintptr_t)&ids[1], 0}; int narrow = 0; memset(buf, 0x66, 64);
        if (is(n, "SetSupportedNpadIdType")) { if (R(20)) continue; x[0] = (uint64_t)(uintptr_t)ids; x[1] = (uint64_t)R(5); if (R(3)) ids[0] = 0, ids[1] = 0x20, ids[2] = 1; }
        else if (is(n, "SetSupportedNpadStyleSet")) { if (R(20)) continue; x[0] = (uint64_t[]){0, 1, 3, 7, 0x1f, 0x1f, 8, 0x18, 0x10, 0xffffffff}[R(10)]; }
        else if (is(n, "GetNpadStates")) x[1] = (uint64_t)(int64_t)(R(18) - 1); else if (is(n, "GetNpadStateE")) x[1] = x[2];
        else if (is(n, "SwapNpad") || is(n, "Merge") || is(n, "GetJcmsHandle")) x[0] = x[2], x[1] = x[3]; else if (is(n, "BindNpad")) x[0] = x[2], x[1] = (uint64_t)(uintptr_t)events[R(12)], x[2] = (uint64_t)R(2);
        else if (is(n, "HoldTypeEN") || is(n, "SetNpadCommunication") || is(n, "SetNpadHandheld")) x[0] = (uint64_t)R(3); else if (is(n, "Protection")) x[0] = x[2], x[1] = (uint64_t)R(2), narrow = 1;
        else if (is(n, "HandlesEPNS0_19SixAxis") || is(n, "GetVibrationDeviceHandles")) x[1] = (uint64_t)(int64_t)(R(4) - 1), x[3] = R(3) ? 1ull << R(5) : 0x1f;
        else if (is(n, "SendVibrationValues")) x[0] = (uint64_t)(uintptr_t)handles, x[1] = (uint64_t)(uintptr_t)values, x[2] = (uint64_t)(int64_t)(R(6) - 1); else if (is(n, "SendVibrationValueE") || is(n, "InitializeVibration") || is(n, "DeviceMounted")) x[0] = R(30) ? (uint64_t)(uintptr_t)handles : 0, x[1] = (uint64_t)(uintptr_t)values;
        else if (is(n, "GetVibrationDeviceInfo") || is(n, "GetActualVibration") || is(n, "GetSixAxisSensorStateE")) x[1] = (uint64_t)(uintptr_t)handles; else if (is(n, "GetSixAxisSensorStates")) x[1] = (uint64_t)(int64_t)(R(18) - 1), x[2] = (uint64_t)(uintptr_t)handles; else if (is(n, "FusionParametersEPf")) x[1] = x[0] + 8;
        else if (is(n, "ERKNS0_19SixAxisSensorHandle")) x[0] = (uint64_t)(uintptr_t)handles; else if (is(n, "ControllerColorEPNS0_19NpadControllerColorES2")) x[1] = x[0] + 16;
        else if (is(n, "ShowControllerSupport")) { memset(arg, 0, sizeof arg); arg[0] = (int8_t)R(4); arg[1] = (int8_t)(1 + R(4)); arg[2] = (int8_t)R(2); arg[5] = (int8_t)R(2); int with = is(n, "ResultInfo"); x[0] = with ? R(9) ? x[0] : 0 : (uint64_t)(uintptr_t)arg; if (with) x[1] = R(20) ? (uint64_t)(uintptr_t)arg : 0; }
        else if (is(n, "ERKj") || is(n, "Assignment")) x[is(n, "EPj") ? 1 : 0] = x[2];
        if (is(n, "DisconnectNpad") && !R(9)) x[0] = 0; if (is(n, "NmousePointer") || is(n, "LedPattern")) narrow = 1; if (is(n, "GetPalmaConnection") && R(2)) x[0] = 0; if (is(n, "TouchScreenStatesI") || is(n, "GestureStates")) x[1] = (uint64_t)R(is(n, "Gesture") ? 17 : 14);
        TRACE("%s:", n); uint64_t r = ((uint64_t (*)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t))hook(n))(x[0], x[1], x[2], x[3], x[4]);
        if (!old_hooks[k].nothing) TRACE(" = %llx", (unsigned long long)(narrow ? r & 0xff : r & 0xffffffff));
        uint64_t h = 1; for (size_t i = 0; i < sizeof buf / 8; i++) h = (h ^ ((uint64_t *)buf)[i]) * 1099511628211ull; TRACE(" %llx\n", (unsigned long long)h);
    }
}
// One read of player 1 and of the touch screen, as a game's frame has them
static void read_all(void) {
    PnNpadState s; uint32_t id = 0; CALL(void, "_ZN2nn3hid12GetNpadStateEPNS0_16NpadFullKeyStateERKj", (PnNpadState *, const uint32_t *))(&s, &id); if (!(s.attributes & 1)) { id = 0x20; CALL(void, "_ZN2nn3hid12GetNpadStateEPNS0_17NpadHandheldStateERKj", (PnNpadState *, const uint32_t *))(&s, &id); }
    TRACE("%llx %d %d %d %d,", (unsigned long long)s.buttons, s.lx, s.ly, s.rx, s.ry); struct { int64_t n; int32_t count, z; uint32_t t[10]; } t; memset(&t, 0, sizeof t); CALL(void, "_ZN2nn3hid19GetTouchScreenStateILm1EEEvPNS0_16TouchScreenStateIXT_EEE", (void *))(&t); TRACE(" %d at %u %u\n", t.count, t.t[4], t.t[5]);
}
static char folder[64];
static void in_file(char *out, const char *name) { sprintf(out, "%s/%s", folder, name); }
static void by_frames(int rust, const void *a) {   // DM_KEYS applied at the reads of its frames, and DM_REC of what the front end does meanwhile
    int how = *(const int *)a; char p[200], q[200]; begin(rust, &(setup){.mode = 0}); in_file(p, "rec"); in_file(q + 1, "keys"); q[0] = '@'; env("DM_REC", how == 3 ? "/nowhere/x" : p); FILE *f = fopen(q + 1, "w");
    fputs("f3:A~f2,f5:B+LUp~f1,\nf9:T0.25x0.5~f4,f13:T0.5x0.75~f2,f20:X~f0,f22:L0.5/-0.25~f3*4/6,f60:Shake~f5", f); fclose(f); env("DM_KEYS", how == 0 ? q : how == 1 ? "f1:A~f2*30/3" : how == 2 ? NULL : how == 4 ? "@/nowhere/y" : "8,f2:Nope+A~f1"); EITHER(hid_keys_init)();
    CALL(void, "_ZN2nn3hid24SetSupportedNpadStyleSetENS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE", (uint32_t))(0x1f);
    for (int i = 0; i < 120; i++) { frame++; clock_ns += 16 * NS; if (how == 1 && i == 40) EITHER(dm_keys_stop)(); for (int n = R(4); n > 0; n--) { if (!R(2)) front(); read_all(); } }
    fflush(stderr); pid_t child = fork(); if (!child) exit(0); waitpid(child, NULL, 0);   // the end of the recording is written as the process ends
    f = fopen(p, "r"); if (f) { for (int c; (c = fgetc(f)) != EOF;) fputc(c, stderr); fclose(f); }
}
static void by_seconds(int rust, const void *a) {   // DM_KEYS by its thread: read in the middle of each hold and between them
    (void)a; begin(rust, &(setup){.mode = 0}); env("DM_KEYS", "0.2:A~0.2,0.6:B+RRight~0.2,1.0:T0.5x0.5~0.2,f1:X~f1,1.4:Y"); real_clock = 1; uint64_t t0 = now_ns(); EITHER(hid_keys_init)();
    CALL(void, "_ZN2nn3hid24SetSupportedNpadStyleSetENS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE", (uint32_t))(0x1f);
    for (int i = 0; i < 9; i++) { uint64_t until = t0 + (uint64_t)(100 + 200 * i) * NS; while (now_ns() < until) usleep(500); read_all(); if (i == 6) __atomic_store_n(&frame, 1, __ATOMIC_SEQ_CST); if (i == 7) __atomic_store_n(&frame, 9, __ATOMIC_SEQ_CST); }
}
static void lines(int rust, const void *a) {   // DM_CTL, a line at a time, read in the middle of what it holds and after it
    (void)a; begin(rust, &(setup){.mode = 0}); g_mod = mods; g_nmod = 1; strcpy(mods[0].name, "main"); mods[0].base = image; uint64_t at = (uint64_t)(uintptr_t)image + 0x40; memcpy(image + 0x30, &at, 8); real_clock = 1;
    CALL(void, "_ZN2nn3hid24SetSupportedNpadStyleSetENS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE", (uint32_t))(0x1f);
    char p[200], dump_to[300]; in_file(p, "ctl"); snprintf(dump_to, sizeof dump_to, "memdump 7000 0x20 %s/dump\n", folder); FILE *f = fopen(p, "w"); fputs("B\n", f); fflush(f); env("DM_CTL", p); EITHER(hid_keys_init)(); usleep(50000);
    const char *const all[] = {"A+LUp~0.4\n", "#x\n\nY~0.4\r\n", "T0.5x0.25~0.4\n", "p2 on\n", "p3 X~0.4\n", "p3 off\np9 on\n", "dump\nshot /tmp/x y.png\ncapture 3\n", "env  DM_X=1=2\nenv DM_Y\nenv DM_Z=\nenv PN_ONLINE_KEY=secret\nenv PN_NEXTENDO_X\n", "peek 7000 4\npeek 7000 0\n", dump_to, "cvari 20 -5\ncvarf 0x20 0.5\n", "fps 30\nfps 33\n", "drag 0.1 0.2 0.5 0.6 0.4\ndrag 1 2\n", "Nope~0.4\n", "half", " a line\n", "rewritten"};
    for (size_t i = 0; i < sizeof all / sizeof *all; i++) {
        if (i + 1 == sizeof all / sizeof *all) { fclose(f); f = fopen(p, "w"); fputs("ZL~0.4\n", f); } else fputs(all[i], f);
        fflush(f); usleep(250000); if (i != 12) read_all(); usleep(450000); read_all();
    }
}
int main(void) {
    static const force_table tables[] = {TABLE(pn_hle_hid_force), TABLE(pn_hle_hid_motion_force), TABLE(pn_hle_hid_vibration_force), TABLE(pn_hle_hid_screen_force), TABLE(pn_hle_hid_absent_force)}; same_tables(tables, 5);
    static const setup every[] = {{.mode = 1, .says = "hid supported controller ids"}, {.mode = 0, .axes = "x,-z,y", .sens = "2", .phone = "auto", .rumble = "1", .says = "[hid] motion player 1"}, {.mode = 0, .axes = "x,x,y", .phone = "1", .sign = "-1", .says = "is not like"}, {.mode = 1, .off = "0", .phone = "0", .sens = "-1", .says = "hid: the game swaps npads"}, {.mode = 0, .says = "said once"}, {.mode = 1, .rumble = "", .says = "suppressing further disconnect logs"}};
    for (size_t i = 0; i < sizeof every / sizeof *every; i++) rng += i * 977, same_trace("every call", every_call, &every[i], every[i].says, 0);
    snprintf(folder, sizeof folder, "/tmp/compare_hid.XXXXXX"); if (!mkdtemp(folder)) return 2;
    static const char *const kept[] = {"~f", "the remaining steps are dropped", "~f", "unknown key name: Nope", "cannot read /nowhere/y"}; for (int i = 0; i < 5; i++) same_trace("by frames", by_frames, &i, kept[i], 0);
    same_trace_of_threads("by seconds", by_seconds, NULL, "DM_KEYS: 5 steps", 0); same_trace_of_threads("DM_CTL", lines, NULL, "online play's keys are the launcher's", 0);
    char cmd[200]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", folder); if (system(cmd)) return 2;
    return done("hid");
}
