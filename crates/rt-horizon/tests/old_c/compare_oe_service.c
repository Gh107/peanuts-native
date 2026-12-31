// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/oe.rs and its parts against the C they were ported from (services.h): every hook, the front end's calls and the applets in random order, the event
// of the queue and the blocking pop, the launcher that takes or refuses another program, its parameter, and DM_OE_SCRIPT. Built and run by tests/test_services_old_c.py.
#include "services.h"
#include <fcntl.h>
#define dm_opmode old_dm_opmode
#define dm_set_opmode old_dm_set_opmode
#define dm_applet_enter old_dm_applet_enter
#define dm_applet_leave old_dm_applet_leave
#define dm_focus_set old_dm_focus_set
#define dm_program_return old_dm_program_return
#define dm_lang_index old_dm_lang_index
#define nxhost_exec_program_callback old_nxhost_exec_program_callback
#define nxhost_graphics_mode_set old_nxhost_graphics_mode_set
int dm_opmode(void); void dm_set_opmode(int m); void dm_applet_enter(const char *name); void dm_applet_leave(void); void dm_focus_set(int st); int dm_lang_index(void); void nxhost_graphics_mode_set(int scale, int m);
// (the C's own default for a host without hle_hid.c does nothing: its call goes to the stand-in, as the Rust's does)
#define HID_void old_hid_default(void)
#define HID_ told_hid()
#define dm_hid_opmode_changed(...) HID_##__VA_ARGS__
int hle_signal_bound_system_event(void *ev); static void told_hid(void) { hle_signal_bound_system_event(NULL); hle_signal_bound_system_event(NULL); }   // the events of No1 and Handheld, which `begin` binds for the Rust
#include "../../../../archive/c-reference/engine/host/hle_oe.c"
#undef dm_opmode
#undef dm_set_opmode
#undef dm_applet_enter
#undef dm_applet_leave
#undef dm_focus_set
#undef dm_program_return
#undef dm_lang_index
#undef nxhost_exec_program_callback
#undef nxhost_graphics_mode_set
#undef dm_hid_opmode_changed
int dm_opmode(void), dm_lang_index(void), dm_program_return(int index); void dm_applet_enter(const char *name), dm_applet_leave(void), dm_focus_set(int st), nxhost_graphics_mode_set(int scale, int m), nxhost_exec_program_callback(oe_exec_fn fn, void *ctx);
extern const hle_force_ent pn_hle_oe_force[62], pn_hle_hid_force[41];
#define EITHER(name) (is_rust ? name : old_##name)

// ---------- The rest of the host ----------
dm_game_profile_t g_profile; static uint8_t events[8][0x80]; static int real_clock, waits; static volatile int leaves_late;
// Both script workers read the clock before parsing even an invalid entry. Hold
// that first read until the calling thread has bound and cleared the event.
static pthread_mutex_t script_clock = PTHREAD_MUTEX_INITIALIZER;
uint64_t now_ns(void) {
    if (!real_clock) return 0;
    struct timespec t;
    pthread_mutex_lock(&script_clock);
    clock_gettime(CLOCK_MONOTONIC, &t);
    pthread_mutex_unlock(&script_clock);
    return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec;
}
static void arg(const void *p) { uintptr_t d = (uintptr_t)p - (uintptr_t)events; if (d < sizeof events) TRACE(" e%d", (int)(d / 0x80)); else TRACE(" queue's"); }   // (each side has its own event of the queue)
static int quiet; int hle_signal_bound_system_event(void *ev) { (void)ev; TRACE("<style>"); return 1; }
void hle_bind_system_event(void *ev, int autoclear) { if (quiet) return; TRACE("<bind"); arg(ev); TRACE(" %d>", autoclear); }
void hle_signal_system_event(void *ev) { TRACE("<signal"); arg(ev); TRACE(">"); }
void hle_clear_system_event(void *ev) { TRACE("<clear"); arg(ev); TRACE(">"); }
void dm_thread_native_wait(int entering) { if (entering) __atomic_add_fetch(&waits, 1, __ATOMIC_SEQ_CST); }
void dm_audio_suspend(int on) { TRACE("<audio %d>", on); } void dm_gfx_suspend(int on) { TRACE("<graphics %d>", on); } void guest_clock_freeze_for(int reason, int on) { TRACE("<clock %d %d>", reason, on); }
void dm_rec_finish(void) {} static void (*late)(void *);
void plat_after_ns(uint64_t ns, void (*fn)(void *), void *ctx) { TRACE("<after %llu>", (unsigned long long)ns); late = fn; if (leaves_late) fn(ctx); }
void *guest_sym(const char *name) { (void)name; abort(); }

// ---------- The scripts ----------
typedef struct { const char *opmode, *scale, *lang, *previous; int mode, boost; const char *says; } setup;
#define CALL(ret, name, params) ((ret (*) params)hook(name))
static void begin(int rust, const setup *s) {
    is_rust = rust; g_profile.opmode = (uint32_t)s->mode; g_profile.perf_boost = (uint32_t)s->boost; env("DM_OPMODE", s->opmode); env("DM_GRAPHICS_SCALE", s->scale); env("DM_LANG", s->lang); env("DM_PREV_PROGRAM", s->previous);
    if (rust) pn_hz_app_profile(&(PnAppProfile){.opmode = s->mode, .perf_boost = s->boost != 0});
    quiet = 1; static uint8_t style[2][0x80]; if (rust) for (int i = 0; i < 41; i++) if (strstr(pn_hle_hid_force[i].name, "BindNpadStyleSetUpdateEvent")) for (uint32_t n = 0; n < 2; n++) ((void (*)(const uint32_t *, void *, int))pn_hle_hid_force[i].fn)(&(uint32_t){n ? 0x20 : 0}, style[n], 1);
    quiet = 0;
}
static int is(const char *name, const char *part) { return strstr(name, part) != NULL; }
static void every_call(int rust, const void *a) {
    begin(rust, a); int open = 0;
    for (int step = 0; step < 30000; step++) {
        if (!R(4)) switch (R(6)) {   // the front end, and the stand-ins of applets
        case 0: { int f = 1 + R(3); TRACE("focus %d:", f); EITHER(dm_focus_set)(f); break; }
        case 1: { int s = R(6) - 2, m = R(4) - 1; TRACE("panel %d %d:", s, m); EITHER(nxhost_graphics_mode_set)(s, m); break; }
        case 2: if (open < 3) open++, EITHER(dm_applet_enter)("test"); break;
        case 3: if (open) open--, EITHER(dm_applet_leave)(); break;
        case 4: TRACE("mode %d language %d", EITHER(dm_opmode)(), EITHER(dm_lang_index)()); break;
        default: TRACE("%d", EITHER(dm_program_return)(R(3)));
        }
        else {
            int k = R(old_count); const char *name = old_hooks[k].name; if (is(name, "ExecuteProgram") || is(name, "TryPopLaunch") || is(name, "PopNotificationMessageEv")) continue;
            uint32_t out[8]; memset(out, 0x77, sizeof out); uint64_t x[4]; for (int i = 0; i < 4; i++) x[i] = (uint64_t)(uintptr_t)&out[2 * i];
            if (is(name, "ChangeEventE")) x[0] = (uint64_t)(uintptr_t)events[R(6)]; else if (is(name, "EnabledEb") || is(name, "ExtendedEb") || is(name, "UnsafeEb")) x[0] = PICK(((uint64_t[]){0, 1, 0x100, 0x101, 0xffffff00})); else if (is(name, "ModeE")) x[0] = (uint64_t)(int64_t)(R(6) - 1), x[1] = rnd();
            else if (is(name, "DisplayResolutionE")) { if (!R(3)) x[0] = 0; if (!R(3)) x[1] = 0; }
            TRACE("%s:", name); uint64_t r = ((uint64_t (*)(uint64_t, uint64_t, uint64_t, uint64_t))hook(name))(x[0], x[1], x[2], x[3]);
            if (is(name, "MessageEventEv")) arg((void *)(uintptr_t)r); else if (is(name, "DesiredLanguage") || is(name, "ResourceUser")) TRACE(" = %llx", (unsigned long long)r); else if (!old_hooks[k].nothing) TRACE(" = %x", (unsigned)r);
            dump("", out, sizeof out);
        }
        TRACE("\n");
    }
}
static void *change_later(void *a) { (void)a; while (!__atomic_load_n(&waits, __ATOMIC_SEQ_CST)) usleep(1000); usleep(20000); EITHER(dm_focus_set)(2); return NULL; }
static void waits_for_one(int rust, const void *a) {   // the blocking pop, with one in the queue and with none
    begin(rust, a); uint32_t (*pop)(void) = CALL(uint32_t, "_ZN2nn2oe22PopNotificationMessageEv", (void)); EITHER(dm_focus_set)(3); TRACE("%u, waited %d\n", pop(), waits);
    pthread_t th; pthread_create(&th, NULL, change_later, NULL); uint32_t m = pop(); pthread_join(th, NULL); TRACE("%u, waited %d\n", m, waits > 0);
}
static int asked; static int launcher(void *ctx, int index, const void *param, size_t n) { TRACE("<launcher %d %d", ctx == &asked, index); if (param) dump("", param, n); TRACE(" %zu>\n", n); return asked++ >= 2; }
static int slow(void *ctx, int index, const void *param, size_t n) { (void)ctx; (void)param; TRACE("<asked %d %zu>\n", index, n); usleep(200000); return 0; }
#define EXECUTE CALL(void, "_ZN2nn2oe14ExecuteProgramEiPKvm", (int, const void *, size_t))
static void *second(void *a) { usleep(80000); EXECUTE(*(int *)a, "second", 7); return NULL; }
static void program(int rust, const void *a) {
    int how = *(const int *)a; begin(rust, &(setup){.mode = 1}); static uint8_t big[5000]; for (int i = 0; i < 5000; i++) big[i] = (uint8_t)i; env("DM_PROGRAM_ID", how & 1 ? "0100000000abcde1" : NULL);
    EXECUTE(1, "/back", 6); TRACE("no launcher: %d\n", EITHER(dm_program_return)(0)); if (how == 3) { EITHER(nxhost_exec_program_callback)(slow, NULL); int two = 2; pthread_t th; pthread_create(&th, NULL, second, &two); EXECUTE(1, NULL, 9); pthread_join(th, NULL); return; }
    EITHER(nxhost_exec_program_callback)(launcher, &asked); EXECUTE(16, NULL, 0); EXECUTE(-1, NULL, 0); EXECUTE(3, big, sizeof big); TRACE("%d\n", EITHER(dm_program_return)(0));
    leaves_late = how == 2; if (how == 1) EITHER(dm_program_return)(0); EXECUTE(2, "/launcher:off", 13); TRACE("not reached\n");   // the third is taken: the process ends with 0
}
static char folder[64];
static void parameter(int rust, const void *a) {
    const char *file = *(const char *const *)a; char p[200]; if (file) snprintf(p, sizeof p, "%s%s", *file == '/' ? folder : "", file); begin(rust, &(setup){.mode = 1}); env("DM_LAUNCH_PARAM", file ? p : NULL); static uint8_t buf[5000]; size_t n;
    unsigned (*pop)(size_t *, uint8_t *, size_t) = CALL(unsigned, "_ZN2nn2oe21TryPopLaunchParameterEPmPvm", (size_t *, uint8_t *, size_t));
    for (int i = 0; i < 4; i++) { n = 99; TRACE("%u", pop(&n, i ? buf : NULL, i == 1 ? 0 : sizeof buf)); TRACE(" %zu", n); } uint32_t h = 0; for (int i = 0; i < 5000; i++) h = h * 31 + buf[i]; TRACE(" %x\n", h);
}
static void cut_parameter(int rust, const void *a) { begin(rust, &(setup){.mode = 1}); char p[200]; snprintf(p, sizeof p, "%s/five", folder); env("DM_LAUNCH_PARAM", p); uint8_t buf[8] = {0}; TRACE("%u", CALL(unsigned, "_ZN2nn2oe21TryPopLaunchParameterEPmPvm", (size_t *, uint8_t *, size_t))(NULL, buf, *(const size_t *)a)); dump("", buf, 8); }
static void scripted(int rust, const void *a) {
    const char *const *s = a; begin(rust, &(setup){.mode = 1}); real_clock = 1; env("DM_OE_SCRIPT", s[0]); CALL(void, "_ZN2nn2oe42SetOperationModeChangedNotificationEnabledEb", (unsigned))(1); CALL(void, "_ZN2nn2oe42SetGraphicsScaleChangedNotificationEnabledEb", (unsigned))(1);
    uint32_t m = 0;
    pthread_mutex_lock(&script_clock);
    CALL(void *, "_ZN2nn2oe27GetNotificationMessageEventEv", (void))();
    pthread_mutex_unlock(&script_clock);
    usleep(400000);
    while (CALL(unsigned, "_ZN2nn2oe25TryPopNotificationMessageEPj", (uint32_t *))(&m)) TRACE("message %u\n", m);
}
static void no_applet(int rust, const void *a) { begin(rust, &(setup){.mode = 1}); if (*(const int *)a) EITHER(dm_focus_set)(4); EITHER(dm_applet_leave)(); }
static void put(const char *name, size_t n) { char p[200]; snprintf(p, sizeof p, "%s/%s", folder, name); FILE *f = fopen(p, "wb"); for (size_t i = 0; i < n; i++) fputc((int)(i * 7 & 255), f); fclose(f); }
int main(void) {
    same_table(pn_hle_oe_force, sizeof pn_hle_oe_force);
    static const setup every[] = {{.mode = 1, .says = "oe operation mode 1"}, {.mode = 1, .boost = 1, .scale = "2", .lang = "fr-FR", .previous = "2", .says = "language: DM_LANG=fr-FR is fr"}, {.opmode = "0", .mode = 1, .scale = "", .lang = "ja", .previous = "", .says = "oe operation mode 0"}, {.opmode = "x", .mode = 1, .scale = "7", .lang = "english", .previous = "x", .says = "[RED] DM_GRAPHICS_SCALE=7"}, {.opmode = "-3", .scale = "0", .lang = "", .says = "graphics scale 0 in every"}, {.mode = 0, .lang = "es-MX", .says = "oe::GetRegionCode: 1 for language es-419"}};
    for (size_t i = 0; i < sizeof every / sizeof *every; i++) rng += i * 977, same_trace("every call", every_call, &every[i], every[i].says, 0);
    same_trace("waits", waits_for_one, &every[0], "15, waited 0", 0);
    static const char *const ends[] = {"handing off to the launcher", "ExitProcess of program 0100000000abcde1", "[RED] oe::ExecuteProgram: the exit did not finish", "came while another call was asked"}; for (int i = 0; i < 4; i++) same_trace(ends[i], program, &i, ends[i], 0);
    snprintf(folder, sizeof folder, "/tmp/compare_oe.XXXXXX"); if (!mkdtemp(folder)) return 2; put("five", 5), put("empty", 0), put("most", 4096), put("more", 4097);
    static const char *const files[] = {NULL, "", "none", "/five", "/empty", "/most", "/more", "/gone", "/."}; for (int i = 0; i < 9; i++) same_trace("launch parameter", parameter, &files[i], i < 3 ? "0 00 00 00 0 0" : i == 3 || i == 5 ? "bytes from" : "[RED]", 0);
    for (size_t n = 4; n < 7; n++) same_trace("a small buffer", cut_parameter, &n, n < 5 ? "longer than 4 bytes" : "5 bytes from", 0);
    static const char *const scripts[] = {"focus=3@0,focus=1@0.05,opmode=0@0.1,gscale=2@0.15,,gscale=-1@0.2,bg=1@0.25,bg=0@0.3", "opmode=1@0,focus=2@-4", "focus=1", "sleep=1@0"};
    for (int i = 0; i < 2; i++) same_trace_of_threads("DM_OE_SCRIPT", scripted, &scripts[i], "message 15", 0);
    same_trace("DM_OE_SCRIPT", scripted, &scripts[2], "should be key=value@seconds", 1);
    same_trace("DM_OE_SCRIPT", scripted, &scripts[3], "unknown key", 1);
    for (int i = 0; i < 2; i++) same_trace("not an applet", no_applet, &i, i ? "invalid state 4" : "without dm_applet_enter", 1);
    char cmd[200]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", folder); if (system(cmd)) return 2;
    return done("oe");
}
