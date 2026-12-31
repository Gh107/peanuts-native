// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/fps_lock.rs and its parts against the C they were ported from (services.h): a made-up main with rows of every kind, whose game changes its fields between
// the presents, sead's controller at its gate, the front end, the limiter on a clock of the test's own, and DM_CTL's lines. Built and run by tests/test_services_old_c.py.
#define PN_HAS_RT_SCHEDULER 1
#define PN_HAS_RT_MEMORY 1
#define OWN_RATES
#define OWN_POLL
#define DM_TEST_THERMAL 1
#include "services.h"
#include <fcntl.h>
#include <math.h>
#include <sys/mman.h>
#define dm_fps_lock_tick old_dm_fps_lock_tick
#define dm_fps_step_fold old_dm_fps_step_fold
#define dm_fps_target old_dm_fps_target
#define dm_fps_target_gen old_dm_fps_target_gen
#define dm_fps_target_set old_dm_fps_target_set
#define dm_fps_lock_engine old_dm_fps_lock_engine
#define dm_fps_lock_floor old_dm_fps_lock_floor
#define dm_fps_lock_unreal old_dm_fps_lock_unreal
#define dm_fps_lock_rates old_dm_fps_lock_rates
#define dm_fps_limit_step old_dm_fps_limit_step
#define dm_fps_hold60 old_dm_fps_hold60
#define dm_fps_cap_get old_dm_fps_cap_get
#define dm_fps_plan_step_take old_dm_fps_plan_step_take
#define nxhost_fps_limit_get old_nxhost_fps_limit_get
#define nxhost_fps_limit_set old_nxhost_fps_limit_set
#define nxhost_fps_decoupled old_nxhost_fps_decoupled
#define nxhost_fps_decouple_set old_nxhost_fps_decouple_set
#define nxhost_fps_hold60_set old_nxhost_fps_hold60_set
#define dm_ctl_cvar_f32 old_dm_ctl_cvar_f32
#define dm_ctl_cvar_i32 old_dm_ctl_cvar_i32
#define dm_ctl_peek old_dm_ctl_peek
#define dm_ctl_memdump old_dm_ctl_memdump
// (the C's own default for a host without loader.c: its call goes to the test's)
#define PLAN_void plan_default(void)
#define PLAN_ plan_now()
#define dm_fpslocker_plan_active(...) PLAN_##__VA_ARGS__
static int plan; static int plan_now(void) { return plan; }
#include "../../../../archive/c-reference/engine/host/hle_fpslock.c"
#undef dm_fps_lock_tick
#undef dm_fps_step_fold
#undef dm_fps_target
#undef dm_fps_target_gen
#undef dm_fps_target_set
#undef dm_fps_lock_engine
#undef dm_fps_lock_floor
#undef dm_fps_lock_unreal
#undef dm_fps_lock_rates
#undef dm_fps_limit_step
#undef dm_fps_hold60
#undef dm_fps_cap_get
#undef dm_fps_plan_step_take
#undef nxhost_fps_limit_get
#undef nxhost_fps_limit_set
#undef nxhost_fps_decoupled
#undef nxhost_fps_decouple_set
#undef nxhost_fps_hold60_set
#undef dm_ctl_cvar_f32
#undef dm_ctl_cvar_i32
#undef dm_ctl_peek
#undef dm_ctl_memdump
#undef dm_fpslocker_plan_active
int dm_fpslocker_plan_active(void) { return plan; }
void dm_fps_lock_tick(void), dm_fps_step_fold(void), dm_fps_target_set(int, const char *), nxhost_fps_limit_set(int), nxhost_fps_decouple_set(int), nxhost_fps_hold60_set(int);
void hid_keys_init(void);
int dm_fps_target(void), dm_fps_target_gen(void), dm_fps_lock_engine(void), dm_fps_lock_floor(void), dm_fps_lock_unreal(void), dm_fps_lock_rates(void), dm_fps_limit_step(void), dm_fps_hold60(void), dm_fps_cap_get(void), dm_fps_plan_step_take(uint64_t *);
int nxhost_fps_limit_get(void), nxhost_fps_decoupled(void);
#define EITHER(name) (is_rust ? name : old_##name)

// ---------- The rest of the host ----------
#define IMAGE 0x80000   // main: pointers and fields in its first half, the objects behind them in the other, none of them readable from SHUT on
#define SHUT 0x7c000
#define BUILD "0123456789abcdef0123456789abcdef"
dm_game_profile_t g_profile; static module_t mods[2]; module_t *g_mod = mods; int g_nmod; static uint8_t *image, page[0x40] __attribute__((aligned(8))); static uint32_t limit_word;
static uint64_t clock_ns; static int hot, movie, gated, fb_result, latency_on; static void (*gate_fn)(uint64_t *, int), (*old_gate)(uint64_t *, int);
int plat_mem_read(uint64_t a, void *out, size_t n) { uint64_t lo = (uint64_t)(uintptr_t)image; if (a < lo || n > SHUT || a > lo + SHUT - n) return -1; memcpy(out, (void *)(uintptr_t)a, n); return 0; }
void dm_guest_write_prepare(void *p, size_t n) { TRACE("<write %llx %zu>", (unsigned long long)((uint8_t *)p - image), n); }
void gate_obs_set(int id, void (*fn)(uint64_t *, int)) { if (id != OBS_SEAD_RATE) abort(); gate_fn = fn; }
int gate_obs_present(int id) { return id == OBS_SEAD_RATE && gated; }
void *guest_sym(const char *name) { (void)name; abort(); }
uint64_t now_ns(void) { return clock_ns; }
uint64_t plat_abs_time(void) { return clock_ns; }
void plat_wait_until(uint64_t t) { TRACE("<until %llu>", (unsigned long long)t); if (t > clock_ns && t < clock_ns + 1000000000) clock_ns = t; }
int __wrap_clock_gettime(clockid_t c, struct timespec *t) { (void)c; t->tv_sec = (time_t)(clock_ns / 1000000000); t->tv_nsec = (long)(clock_ns % 1000000000); return 0; }
int dm_movie_playing(void) { return movie; } int dm_thermal_capped(void) { TRACE("<hot?>"); return hot; }
uint64_t vka_panel_tick(uint64_t period) { return period / 16 * 16 + 7; }
int32_t pn_sched_rate_limit(int32_t l, int32_t own, bool h, bool one, bool clocked) { TRACE("<limit %d %d %d %d %d>", l, own, h, one, clocked); return l == 1 ? h ? 30 : 47 : l; }
int32_t pn_sched_rate_held(int32_t l) { TRACE("<held %d>", l); return l; }
int32_t pn_sched_rate_chosen(int32_t l, int32_t own) { return l == 1 ? own + 50 : l; }
uint64_t pn_sched_limit_next(uint64_t *next, uint64_t now, uint64_t period) { TRACE("<next %llu %llu>", (unsigned long long)*next, (unsigned long long)period); uint64_t w = *next > now ? *next : 0; *next = (w ? w : now) + period; return w; }
bool pn_sched_latency_on(void) { return latency_on; } void pn_sched_latency_pad(uint32_t p, uint64_t b, int32_t lx, int32_t ly, int32_t rx, int32_t ry, uint64_t t) { (void)p; (void)b; (void)lx; (void)ly; (void)rx; (void)ry; (void)t; } void pn_sched_latency_poll(uint32_t players, uint64_t now) { (void)players; (void)now; }
uint64_t pn_sched_latency_limit(uint64_t now, uint64_t *next, uint64_t period, uint64_t wake) { (void)now; TRACE("<latency %llu>", (unsigned long long)period); *next += 5; return wake ? wake + 3 : 0; }
int32_t pn_mem_fb_find_sim_time(const PnFbMainImage *m, PnFbSimTimeFound *f) {
    TRACE("<find %zx %zx %zx %zx>", m->text_end, m->ro_off, m->len, m->span); if (fb_result > 0) *f = (PnFbSimTimeFound){.rec_off = 0x3000, .ti_off = 0x40000, .off_rate = 0x34, .off_max = 0x38, .ncache = 3, .cache = {0x100, 0x108, 0x110}}; return fb_result;
}
void pn_mem_fb_set_tick(const PnFbMainImage *m, PnFbEnvGetFn get, PnFbMemReadFn read_fn, PnFbWritePrepFn prepare) {
    uint32_t v = 0; int rc = read_fn((uint64_t)(uintptr_t)image, &v, 4); prepare(image, 4); TRACE("<settings %zx %s %d %x>", m ? m->len : 0, get("DM_FB_SET"), rc, v);
}

// ---------- The scripts ----------
static const char *const kinds[] = {"fps_f32", "fps_f64", "fps_i32", "vsyncs_i32", "ms_f32", "ticks_u32", "secs_f32", "mode_u32", "min_vsyncs_i32", "extra_vsyncs_u8", "interval_i32", "interval_mode_u32"};
static const char *const caps[] = {NULL, "0", "15", "20", "30", "40", "45", "60", "33", "x"}, *const limits[] = {NULL, "0", "1", "20", "30", "45", "60", "120", "-4"};
static int nrows; static uint32_t row_at[16]; static int row_kind[16];
static void store(uint32_t at, const void *p, size_t n) { memcpy(image + at, p, n); }
static void point(uint32_t at, uint32_t to) { uint64_t p = to ? (uint64_t)(uintptr_t)image + to : 0; store(at, &p, 8); }
// What the game puts in a field of the kind: mostly what it would run at
static void game_sets(int k, uint32_t at) {
    uint32_t w[4] = {0}; float f; double d; int odd = !R(8);
    if (k == 0) for (int i = 0; i < 2; i++) f = odd ? 6000 : (float[]){30, 60, 29.97f, 120}[R(4)], memcpy(&w[i], &f, 4);
    else if (k == 1) for (int i = 0; i < 2; i++) d = odd ? 0 : 30 + R(3) * 15, memcpy(&w[2 * i], &d, 8);
    else if (k == 4) f = odd ? 0 : 1000.f / (float)(30 + R(31)), memcpy(w, &f, 4), w[1] = w[0]; else if (k == 6) f = odd ? 9 : 1.f / (float)(30 + R(31)), memcpy(w, &f, 4), w[1] = w[0];
    else if (k == 5) w[0] = w[1] = odd ? 3 : 19200000u / (30 + (unsigned)R(31)); else if (k == 2) w[0] = odd ? 0 : 30 + (unsigned)R(31), w[1] = 30; else if (k == 9) w[0] = rnd();
    else w[0] = odd ? rnd() : (unsigned)R(5), w[1] = (unsigned)R(6);   // counts of vsyncs, a controller's floor and its maximum, modes
    store(at, w, sizeof w);
}
// The controller of a floor row: floor, longest, patience, interval, the next one, the cooldown
static void controller(uint32_t at) { int32_t w[0x14] = {1 + R(2), 1 + R(4), 0, R(9) ? 2 + R(3) * 60 : 2000, 6}; w[0x10] = R(12) ? 1 + R(4) : 7; w[0x11] = R(4); w[0x13] = 6; store(at, w, sizeof w); }
typedef struct { const char *says; int rows, unreal, fps_ptr, steps, frostbite, page, reviewed, drs, bad, floors, calm; } setup;
static uint32_t objects(uint32_t slot) { return IMAGE / 2 + slot * 0x800; }
static char lock_rows[4096];
static void begin(int rust, const setup *s) {
    is_rust = rust; g_nmod = 2; strcpy(mods[0].name, "rtld"); strcpy(mods[1].name, "main"); mods[1].base = image; mods[1].size = IMAGE; mods[1].text_end = 0x1000; mods[1].ro_off = R(4) ? 0x2000 : 0; mods[1].back_off = R(2) ? 0x70000 : 0; strcpy(mods[1].build_id, BUILD);
    char *p = lock_rows; nrows = 0; *p = 0;
    for (int i = 0; i < s->rows; i++) {
        int k = s->floors ? 8 : R(12), direct = !R(3), members = direct ? 0 : R(4), copies = k == 9 || k == 8 || k == 7 ? 1 : 1 + R(2); uint32_t slot = 0x8000 + (uint32_t)i * 0x100, field = 8 * (uint32_t)R(20); char chain[64] = "";
        if (direct) row_at[i] = slot, p += sprintf(p, "%s%s,%s,@0x%x,%d,%d,row %d", i ? ";" : "", BUILD, kinds[k], slot, copies, k == 5 ? 19200000 : 0, i);
        else {
            uint32_t at = slot; for (int m = 0; m <= members; m++) { uint32_t to = objects((uint32_t)(i * 4 + m)); point(at, to); if (m < members) sprintf(chain + strlen(chain), "/0x%x", 0x200 + 8 * m), at = to + 0x200 + 8 * (uint32_t)m; else row_at[i] = to + field; }
            p += sprintf(p, "%s%s,%s,0x%x%s/0x%x,%d,%d,row %d", i ? ";" : "", BUILD, kinds[k], slot, chain, field, copies, k == 5 ? 19200000 : 0, i);
        }
        row_kind[nrows++] = k; game_sets(k, row_at[i]); if (k == 8) controller(row_at[i]);
    }
    if (s->bad) strcpy(p, ";" BUILD ",fps_i32,@0x3,1,0,x");
    env("DM_FPS_LOCK_ROWS", s->rows || s->bad ? lock_rows : NULL);
    if (s->fps_ptr) { mods[1].fps_target_ptr = 0x9000; mods[1].fps_target_field = 0x1dc; point(0x9000, objects(60)); int32_t v = 30; store(objects(60) + 0x1dc, &v, 4); }
    if (s->unreal) {
        static const char *const names[] = {"r.Streaming.PoolSize", "t.MaxFPS", "rhi.SyncInterval", "nvn.SyncInterval", "x"}; int first = s->unreal == 2 ? 2 : 0;
        for (int i = first; i < 5; i++) { PnUeCvar *v = &mods[1].ue_cvar[mods[1].n_ue_cvar++]; strcpy(v->name, names[i]); v->off = 0xa000 + (uint32_t)i * 0x20; point(0xa010 + (uint32_t)i * 0x20, objects(50 + (uint32_t)i)); }
        float f[2] = {30, 30}; int32_t two[2] = {2, 2}; store(objects(51), f, 8); store(objects(52), two, 8); store(objects(53), two, 8);
    }
    fb_result = s->frostbite; if (s->frostbite > 0) { uint64_t ti = (uint64_t)(uintptr_t)image + 0x40000; int32_t r = 30; float m = 30; point(0x100, 0); point(0x108, objects(62)); store(objects(62) + 8, &ti, 8); store(objects(62) + 0x34, &r, 4); store(objects(62) + 0x38, &m, 4); }
    memset(&g_profile, 0, sizeof g_profile); g_profile.fps_target = (uint32_t[]){0, 0, 30, 60}[R(4)]; g_profile.fps_limit = (uint32_t[]){0, 0, 1, 30, 60}[R(5)]; g_profile.present_display = (uint32_t)R(2); strcpy(g_profile.ue_fps_cvar, "t.MaxFPS");
    static PnFpsStepsRow steps[2]; g_profile.nfps_steps = 2; strcpy(g_profile.fps_steps[0].build, "none"); strcpy(g_profile.fps_steps[1].build, s->steps ? BUILD : "other");
    g_profile.fps_steps[1].ptr_off = 0xb000; g_profile.fps_steps[1].mode = 0x210; g_profile.fps_steps[1].count = 0x214; g_profile.fps_steps[1].nderef = 1; g_profile.fps_steps[1].deref[0] = 0x18; memcpy(steps, g_profile.fps_steps, sizeof steps); _Static_assert(sizeof steps[0] == sizeof g_profile.fps_steps[0], "the same row");
    if (s->steps) { point(0xb000, objects(63)); point(objects(63) + 0x18, objects(63) + 0x100); }
    env("DM_FPS_TARGET", PICK(caps)); if (s->calm) env("DM_FPS_TARGET", "60"), store(row_at[0] + 0x40, &(int32_t){3}, 4); env("DM_FPS_LIMIT", PICK(limits)); env("DM_FPS_DECOUPLE", PICK(((const char *[]){NULL, NULL, "0", "1"}))); env("DM_FPS_HOLD60", PICK(((const char *[]){NULL, "0", "1", "-1"})));
    env("DM_PRESENT_INTERVAL", PICK(((const char *[]){NULL, "display", "display", "game"}))); env("DM_FB_SET", R(4) ? NULL : "A.b=1"); env("DM_DYNAMIC_RESOLUTION", PICK(((const char *[]){NULL, "0", "1", "1", "yes"})));
    if (s->drs == 3) env("DM_DYNAMIC_RESOLUTION", "1");
    env("DM_DRS_FLOOR_ROWS", s->drs != 2 ? !s->drs ? NULL : BUILD ",@0xc000,0x3f333333,@0xc100=0x1e254c80/@0xc108=0x72a7f00c5280000c,NieR dynamic resolution" : BUILD ",@0xc001");
    if (s->drs) { uint32_t w = s->drs == 1 ? 0x1e254c80 : 1; uint64_t q = 0x72a7f00c5280000cull; float r[2] = {1, .9f}; store(0xc100, &w, 4); store(0xc108, &q, 8); store(0xc000, r, 8); }
    static const char *const reviewed[] = {NULL, BUILD ",target_i32,@0xd000,1,0;" BUILD ",frame_ms_f32,@0xd004,1,0;" BUILD ",flag_cap_u8,@0xd010,1,1:30", BUILD ",time_step_pair_f32,%0x8,1,60:0.066666667;" BUILD ",time_ratio_f32,%0x10,1,30:2;" BUILD ",zero_u8,@0xd021,1,0;" BUILD ",zero_u16,@0xd024,1,0",
                                          BUILD ",exec,0x1,1,0", "ffffffffffffffffffffffffffffffff,target_i32,@0xd000,1,0", ""};
    env("DM_FPSLOCKER", reviewed[s->reviewed]); mods[1].fpslocker_data_off = 0xe000; plan = !s->reviewed && !R(6); gated = R(2);
    dm_fps_state = s->page ? page : NULL; if (s->page == 2) page[0x3c] = 1; dm_fps_limit_state = R(2) ? &limit_word : NULL; clock_ns = 5000000000ull; gate_fn = NULL;
    if (rust) pn_hz_app_profile(&(PnAppProfile){.fps_target = (int)DM_GAME_FPS_TARGET, .fps_limit = (int)DM_GAME_FPS_LIMIT, .present_display = DM_GAME_PRESENT_DISPLAY != 0, .ue_fps_cvar = DM_GAME_UE_FPS_CVAR, .fps_steps = steps, .nfps_steps = 2}); else gate_fn = old_gate;
}
static void look(void) {   // all that was written: the first 0xf000 bytes and the objects
    uint64_t h = 1; const uint64_t *m = (const uint64_t *)image, *p = (const uint64_t *)page;
    for (uint32_t i = 0; i < IMAGE / 8; i += i == 0xf000 / 8 ? (IMAGE / 2 - 0xf000) / 8 : 1) h = (h ^ m[i]) * 1099511628211ull;
    for (int i = 0; i < 8; i++) h = (h ^ p[i]) * 1099511628211ull;
    TRACE(" %llx %x\n", (unsigned long long)h, limit_word);
}
static void plays(int rust, const void *a) {
    const setup *s = a; begin(rust, s); if (R(5) == 0) { dm_mods_ready = 0; TRACE("early %d %d %d", EITHER(dm_fps_lock_rates)(), EITHER(dm_fps_lock_engine)(), EITHER(dm_fps_lock_unreal)()); dm_mods_ready = 1; }
    uint64_t period = 16666667; int still = 0;
    for (int step = 0; step < 1500; step++) {
        if (!R(200)) period = (uint64_t[]){8333333, 16666667, 18200000, 33333333, 49000000, 50000000, 210000000, 400000000}[R(8)]; clock_ns += period + (uint64_t)R(400000); if (!still && !R(150)) still = 60; if (still) still--;
        if (nrows && !still && !s->calm && !R(3)) { int r = R(nrows); if (row_kind[r] == 8 && R(4)) controller(row_at[r]); else game_sets(row_kind[r], row_at[r]); }
        if (!R(300) && nrows && !s->calm) point(0x8000 + (uint32_t)R(nrows) * 0x100, R(3) ? 0 : SHUT + 0x100); if (!R(100)) hot = R(2); if (!R(100)) movie = R(2); if (!R(200)) latency_on = R(2); if (s->page && !R(60)) page[0x24] = (uint8_t)R(2);
        if (s->steps && !R(20)) { int32_t w[2] = {R(4), 1 + R(3)}; store(objects(63) + 0x310, w, 8); } if (s->reviewed && !R(80)) image[0xd010] = (uint8_t)R(2); if (s->reviewed && !R(9)) image[0xd021] = image[0xd025] = (uint8_t)R(4);
        if (s->frostbite > 0 && !R(50)) { int32_t r = 30; store(objects(62) + 0x34, &r, 4); } if (s->drs && !R(50)) { float r[2] = {.5f, .8f}; store(0xc000, r, 8); }
        switch (s->calm ? 99 : R(40)) {
        case 0: { int c = (int[]){0, 15, 20, 30, 40, 45, 60, 33}[R(8)]; EITHER(dm_fps_target_set)(c, "the test"); break; }
        case 1: EITHER(nxhost_fps_limit_set)((int[]){-1, -7, 0, 1, 20, 30, 40, 45, 60, 120}[R(10)]); break;
        case 2: EITHER(nxhost_fps_decouple_set)(R(3)); break;
        case 3: EITHER(nxhost_fps_hold60_set)(R(3)); break;
        case 4: { uint64_t ns = 1; int on = EITHER(dm_fps_plan_step_take)(&ns); TRACE("given %d %llu", on, (unsigned long long)ns); break; }
        case 5: case 6: case 7: case 8: TRACE("%d %d %d %d %d %d %d %d %d %d %d", EITHER(dm_fps_target)(), EITHER(dm_fps_target_gen)(), EITHER(dm_fps_lock_engine)(), EITHER(dm_fps_lock_floor)(), EITHER(dm_fps_lock_unreal)(), EITHER(dm_fps_lock_rates)(), EITHER(dm_fps_limit_step)(), EITHER(dm_fps_hold60)(), EITHER(dm_fps_cap_get)(), EITHER(nxhost_fps_limit_get)(), EITHER(nxhost_fps_decoupled)()); break;
        case 9: EITHER(dm_fps_step_fold)(); break;
        default:
            if (gated && s->rows && R(6)) { uint64_t r[30]; for (int i = 0; i < 30; i++) r[i] = rnd(); int n = R(30) ? 8 : 29, m = 21, c = 20; r[m] = (uint64_t)(R(20) ? 1 + R(4) : R(12)); r[c] = nrows && row_kind[0] == 8 ? (uint64_t)(uintptr_t)image + row_at[0] : 0;
                gate_fn(r, OBS_SEAD_RATE * 0 + (n | m << 5 | c << 10)); TRACE("gate"); for (int i = 0; i < 30; i++) TRACE(" %llx", (unsigned long long)r[i]); }
            EITHER(dm_fps_lock_tick)();
        }
        look();
    }
}
static char folder[64];
// What DM_CTL asks of the game's memory: the C by its functions, the Rust by the lines of a file, as its thread reads them (compare_hid_service.c has the other lines)
static FILE *asked; static char ctl[96];
static void cvar_f32(uint64_t at, float v) { if (is_rust) fprintf(asked, "cvarf %llx %.9g\n", (unsigned long long)at, v); else old_dm_ctl_cvar_f32(at, v); }
static void cvar_i32(uint64_t at, int v) { if (is_rust) fprintf(asked, "cvari %llx %d\n", (unsigned long long)at, v); else old_dm_ctl_cvar_i32(at, v); }
static void peek(uint64_t at, int n) { if (is_rust) fprintf(asked, "peek %llx %d\n", (unsigned long long)at, n); else old_dm_ctl_peek(at, n); }
static void memdump(uint64_t at, uint64_t n, const char *path) { if (is_rust) fprintf(asked, "memdump %llx %llu %s\n", (unsigned long long)at, (unsigned long long)n, path); else old_dm_ctl_memdump(at, n, path); }
static void console(int rust, const void *a) {
    (void)a; begin(rust, &(setup){.unreal = 1}); char p[6][96]; for (int i = 0; i < 6; i++) snprintf(p[i], sizeof p[i], "%s/dump%d", folder, i), remove(p[i]);
    uint64_t base = (uint64_t)(uintptr_t)image; float odd[8] = {0, -0.f, 1e-7f, 123456789, 0.1f, INFINITY, NAN, 1e20f}; store(0x40, odd, sizeof odd);
    snprintf(ctl, sizeof ctl, "%s/ctl", folder); fclose(fopen(ctl, "wb")); env("DM_CTL", ctl); if (rust) hid_keys_init(), usleep(50000); else LOG("DM_CTL: reading key presses and screenshot requests from %s", ctl);
    asked = fopen(ctl, "ab"); setvbuf(asked, NULL, _IOFBF, 1 << 16);
    cvar_f32(0xa020, 0.3f); cvar_f32(0, 5); cvar_i32(0xa040, -3); cvar_i32(SHUT, 1);
    for (int n = -1; n < 12; n++) peek(base + 0x40, n);
    peek(base + 0x40, 100); peek(16, 4); peek(base + SHUT - 8, 8);
    static const uint64_t sizes[] = {0, 100, 65536, 70000, 1 << 20}; for (int i = 0; i < 5; i++) memdump(base + (i == 4 ? SHUT - 70000 : 0), sizes[i], p[i]);
    memdump(base, 5, "/nowhere/x"); memdump(base, 0, p[5]); fclose(asked);
    for (int i = 0; i < 1000 && access(p[5], F_OK); i++) usleep(5000);
    usleep(20000); look();
    for (int i = 0; i < 5; i++) { uint64_t h = 1; long n = 0; FILE *f = fopen(p[i], "rb"); for (int c; (c = fgetc(f)) != EOF; n++) h = h * 31 + (unsigned)c; fclose(f); TRACE("%ld %llx\n", n, (unsigned long long)h); }
}
int main(void) {
    old_gate = gate_fn; image = mmap(NULL, IMAGE, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0); munmap(image, IMAGE); if (mmap(image, IMAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0) != image) return 2;
    static const setup games[] = {
        {.says = "row 0", .rows = 8}, {.says = "engine frame-limit row", .rows = 11}, {.says = "back to the game's", .rows = 1}, {.says = "frame-rate controller", .rows = 1, .floors = 1}, {.says = "frame-rate controller", .rows = 2, .floors = 1}, {.says = "a malformed engine frame-limit row", .rows = 2, .bad = 1},
        {.says = "Unreal t.MaxFPS", .unreal = 1}, {.says = "Unreal rhi.SyncInterval", .unreal = 2}, {.says = "target frame rate", .fps_ptr = 1}, {.says = "framework step count", .steps = 1}, {.says = "framework step count", .steps = 1, .page = 1, .rows = 3}, {.says = "Frostbite SimulationTimeSettings at", .frostbite = 1},
        {.says = "Frostbite simulation rate left", .frostbite = 1}, {.says = "its type info was not found", .frostbite = -2, .rows = 1}, {.says = "frame limit", .page = 1}, {.says = "frame limit", .page = 2}, {.says = "reviewed memory rows for build", .reviewed = 1, .rows = 2}, {.says = "reviewed memory rows for build", .reviewed = 2}, {.says = "invalid reviewed rows", .reviewed = 3},
        {.says = "main build does not match", .reviewed = 4, .rows = 2}, {.says = "NieR dynamic resolution", .drs = 1, .rows = 2, .reviewed = 5}, {.says = "a malformed dynamic-resolution floor row", .drs = 2}, {.says = "a verified native scale/UV rewrite", .drs = 3}, {.says = "for 10 s: trying interval", .rows = 1, .floors = 1, .calm = 1}, {.says = "frame"}};
    static int said[sizeof games / sizeof *games];   // what a game is there for happens in one of its runs at least
    for (int seed = 0; seed < 4; seed++) for (size_t i = 0; i < sizeof games / sizeof *games; i++) {
        rng += i * 977 + (unsigned)seed; same_trace("a game", plays, &games[i], "", 0);
        long n; int status; char *text = traced(plays, 0, &games[i], &n, &status); said[i] |= strstr(text, games[i].says) != NULL; free(text);
    }
    for (size_t i = 0; i < sizeof games / sizeof *games; i++) if (!said[i]) printf("nothing said of: %s\n", games[i].says), failures++;
    snprintf(folder, sizeof folder, "/tmp/compare_fps.XXXXXX"); if (!mkdtemp(folder)) return 2; same_trace("DM_CTL", console, NULL, "memdump: cannot open /nowhere/x", 0);
    char cmd[200]; snprintf(cmd, sizeof cmd, "rm -rf '%s'", folder); if (system(cmd)) return 2;
    return done("fps_lock");
}
