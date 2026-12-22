// Live control of the replay while the game runs (peanuts-docs/development/android/TESTING.md "Live control"): the host's DM_CTL reader (hle_hid.c ctl_main, a thread polling the file every 100 ms;
// the launcher points DM_CTL at <app files>/ctl.txt) hands the Android-only lines to dm_gfx_ctl / dm_gfx_ctl_env here:
//   "env KEY=VALUE"   queued, applied at the next frame boundary: the first submission after the next present (vka_ctl_sub, under the host's submit lock, so no submission is
//                     being recorded). It sets the value in an override table that vka_env_str, VKA_ENV and VKA_ENV_STR read before the process environment, then bumps
//                     vka_env_gen: every such call site reads its switch again on its next call. "env KEY=" clears an override (the switch reads as unset). The process
//                     environment is left alone (no setenv: vka_ctlenv.h), so a switch read with getenv takes the line at the next start. Switches that need a restart are
//                     named in the log line (g_restart)
//   "capture <n>"     the next n frames, one log line each: draws, skipped draws, render passes, full barriers, clears / copies, submissions, recording ms, GPU ms
//   "screenshot [p]"  the next presented game frame (the window texture, before the present's scaling) as a PNG, by default ctl-shot-<frame>.png beside the control file
//   "stats"           log lines now: the last 60 frames' averages, the frame rate, placed memory, pipelines, the switches set live, and the images by content and by why they stay
// Every answer is a log line starting "[vk] ctl:" (tools/nxctl.sh waits for them)
#include "vka.h"
#include "vk_android.h"
#include "vka_dgate.h"
#include "vka_hal.h"
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#endif
#include "../../include/pn_rt_env.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <zlib.h>
#include <math.h>
#include <sys/stat.h>

_Atomic uint32_t vka_env_gen = 1;   // 1: call sites' zeroed caches read their switch on the first call
static void ctl_sync_live_all(void);
// The launcher's environment set (nxlaunch.c, after its setenv lines): a switch read before it (the present thread starts with the window, before the game's environment:
// DM_VK_FSR was read as unset and FSR stayed off until a live change) is read again at its next call
__attribute__((visibility("default"))) void nxhost_env_changed(void) {
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    pn_rt_env_refresh();
#endif
    atomic_fetch_add(&vka_env_gen, 1);
    ctl_sync_live_all();
}

// ---------- Switches ----------
static vka_ctlenv_tab g_sw = VKA_CTLENV_INIT;   // the switches set live and the lines queued by the control thread (vka_ctlenv.h)
static _Atomic int g_pending; static _Atomic uint64_t g_pend_frame;
uint64_t vka_frame(void);

static int str_get(const char *key, char *out, size_t n) { return vka_ctlenv_get(&g_sw, key, out, n); }   // 1 = set (out holds the value)
int vka_env_str(const char *key, char *out, size_t n) { return str_get(key, out, n); }
// The same for code outside this library's hidden symbols: mod libraries get it in their table (dm_mod.h env_str, filled by hle_mod.c)
__attribute__((visibility("default"))) int nxhost_env_str(const char *key, char *out, size_t n) { return str_get(key, out, n); }
const char *vka_env_str_slow(vka_ctlenv_strc *c, uint32_t gen, const char *key) { return vka_ctlenv_str(c, gen, &g_sw, key); }   // VKA_ENV_STR (vka.h)
// An unset switch's default: a default gate's old one for a game below the gate's epoch (vka_dgate.h), with one [gate] line for the switch in the run; else the call site's
static double gate_default(const char *key, double def) {
    const vka_dgate *gt = vka_dgate_of(vka_dgates, VKA_NDGATES, key, DM_GAME_BASELINE);
    if (!gt) return def;
    static _Atomic unsigned char said[VKA_NDGATES + 1];
    if (!atomic_exchange(&said[gt - vka_dgates], 1)) { char b[192]; vka_dgate_line(b, sizeof b, gt, DM_GAME_BASELINE); LOG("%s", b); }
    return gt->old_default;
}
double vka_env_slow(vka_envc *c, const char *key, double def) {
    uint32_t g = atomic_load(&vka_env_gen);   // before the value: a change applied meanwhile makes the next call read again
    char b[256]; double v = str_get(key, b, sizeof b) ? strtod(b, NULL) : gate_default(key, def);
    // Refresh the cache only to a newer generation, one thread at a time (gen UINT32_MAX while v is written: readers take this slow path meanwhile); a thread whose g is
    // older than the cache's, or that loses the race, returns its value uncached
    uint32_t cur = atomic_load_explicit(&c->gen, memory_order_relaxed);
    if (cur != UINT32_MAX && (int32_t)(g - cur) > 0 && atomic_compare_exchange_strong_explicit(&c->gen, &cur, UINT32_MAX, memory_order_acquire, memory_order_relaxed)) {
        atomic_store_explicit(&c->v, v, memory_order_relaxed); atomic_store_explicit(&c->gen, g, memory_order_release);
    }
    return v;
}

double vka_env_opt_slow(vka_envc *c, const char *key, const char *opt, double def) {   // as vka_env_slow, for one option of the value
    uint32_t g = atomic_load(&vka_env_gen);
    char b[1024]; double v = def;
    if (str_get(key, b, sizeof b)) { const char *o = vka_opt_find(b, opt); if (o && *o && *o != ',') v = strtod(o, NULL); }
    uint32_t cur = atomic_load_explicit(&c->gen, memory_order_relaxed);
    if (cur != UINT32_MAX && (int32_t)(g - cur) > 0 && atomic_compare_exchange_strong_explicit(&c->gen, &cur, UINT32_MAX, memory_order_acquire, memory_order_relaxed)) {
        atomic_store_explicit(&c->v, v, memory_order_relaxed); atomic_store_explicit(&c->gen, g, memory_order_release);
    }
    return v;
}

// Switches read once (at start, or when a device object is made): a live change is logged as taking effect at the next start
static const char *const g_restart[] = {"DM_RES_SCALE", "DM_RES_SCALE_POT", /* PEANUTS: the resolution scale (vka_resscale.inc) */ "DM_VK_VALIDATE", "DM_VK_DRIVER", "DM_VK_HOOKDIR", "DM_VK_PLACED", "DM_VK_PREFAULT", "DM_VK_PCACHE", "DM_VK_GUEST_FPCR", "DM_VK_COMPILE_TRACE", /* PEANUTS: compile wrappers are installed at device creation */ "DM_VK_SHLIB", "DM_VK_SHLIB_CHECK", "DM_VK_GS_CLAIM", "DM_VK_GS_FILL", "DM_VK_QUAD_SHFL", "DM_VK_QUAD_DERIV", "DM_VK_GUARDED_LOG2", /* PEANUTS */ "DM_VK_ADAPT", "DM_VK_POOL_RELAY", "DM_COMPAT", "DM_COMPAT_SKIP", "DM_VK_FB_LOOP", /* PEANUTS: the device extensions (vka_dev.c) */ "DM_VK_SUBGROUP_PIN", "DM_VK_GPL", "DM_VK_MESH", "DM_VK_SUBGROUP_GS", "DM_VK_SHUFFLE_LDS", "DM_VK_ONE_LANE", "DM_VK_ONE_LANE_BASE", "DM_VK_ADPF", "DM_VK_ADPF_PIPELINE", "DM_VK_NANSCAN",
                                        "DM_VK_NANSCAN_STEP", "DM_VK_NANSCAN_DRAWS", "DM_VK_NANSCAN_SERIAL", "DM_VK_NANSCAN_FS", "DM_VK_WORKER",
                                        "DM_VK_WORKER_FRAMES", "DM_VK_TEST_HANG", "DM_LSFG_DLL", "DM_FPS", "NXHOST_VK_SELFTEST", "DM_CTL", "DM_VK_PREWARM", "DM_VK_PREWARM_MAX", "DM_VK_PREWARM_FILE", "DM_VK_LC_GLOBAL",
                                        "DM_VK_PSO_ASYNC", "DM_VK_SPV_OVERRIDE", "DM_VK_TL_HOST", "DM_VK_TABLE_POOL", /* handle tables through the pool (vka_shader.c tabpool) */ "DM_VK_CS_IMG_UBO", /* compute UBO_PTR storage images (vka_shader.c csimg_of) */ "DM_VK_XFB", /* transform feedback (vka_tf.c) */ "DM_VK_UBWC_RAWVIEW", /* the device extension (vka_dev.c) */ "DM_VK_RC_GPU", /* the device extension (vka_dev.c, vka_exec.c) */ "DM_VK_DEPTH_ONLY_BLEND", /* read at pipeline creation (vka_pso.c pstate_fill) */
                                        "DM_VK_FD_ALIAS", /* the exported alias, chosen when the device is made (vka_fd_alias.h) */ "DM_VK_DISP_OBJ", /* its table is made at the first dispatch (vka_draw.c dobj_on) */ NULL};
// Switches the replay reads again after a change (VKA_ENV, or at use); a table, so the log line can say which kind a key is
static const char *const g_live[] = {"DM_VK_TABLE_PREMAKE", /* PEANUTS: a table's first textures made at the draw (vka_draw.c make_images) */ "DM_VK_DRAW", "DM_VK_STATS", "DM_VK_HANG_S", "DM_VK_HANG_EXIT", "DM_VK_FRAME_RATE", "DM_VK_FRAME_RATE_HOLD", "DM_VK_PCACHE_SAVE_S", "DM_VK_GPL_GIVEUP", "DM_VK_GPL_PROBE", "DM_VK_PREWARM_KEEP", "DM_VK_PRETRANSFORM", "DM_VK_FSR", "DM_VK_FSR_SHARP", "DM_VK_TEX_TRACK",
                                     "DM_VK_CHUNK", "DM_VK_PASS_CLEARS", "DM_VK_DS_CLEAR_PASS", "DM_VK_PASS_KEEP", "DM_VK_DYN_FILTER", "DM_VK_DS_PASS" /* PEANUTS(upstream-candidate) */, "DM_VK_PROF", "DM_VK_ROWS", "DM_VK_SYNCLOG", "DM_VK_UBWC", "DM_VK_IMG_UPGRADE", "DM_VK_DONE_LAST", "DM_VK_AFF_REPLAY", "DM_VK_AFF_ALL",
                                     "DM_VK_NANSCAN_DUMP", "DM_VK_TEX_STATS", "DM_VK_TEX_STATS_LINES", "DM_VK_TEX_STATS_DRAWS", "DM_VK_TEX_STATS_TABLE", "DM_VK_RT_LOG", "DM_VK_RT_LOG_LINES", "DM_VK_VB_FILTER", "DM_VK_ENC_BATCH", "DM_VK_ENC_SPIN", "DM_VK_BAR_KEEP", "DM_VK_BLEND_COPY" /* PEANUTS */, "DM_VK_DRV_MEMO", "DM_VK_PUSH_DELTA", "DM_VK_UPLOAD_MT", "DM_VK_UPLOAD_MT_MIN", "DM_VK_UPLOAD_MT_BCN",
                                     "DM_LSFG", "DM_LSFG_MULT", "DM_LSFG_TARGET", "DM_LSFG_FLOW", "DM_VK_DISPATCH_ORDER",
                                     "DM_VK_NDSR", "DM_VK_NDSR_SHARP", "DM_VK_NDSR_INPUT", "DM_VK_PRESENT_NEAREST", "DM_VK_CRT", "DM_VK_CRT_LINES", /* the CRT filter (vka_present.c crt_copy) */
                                     "DM_VK_PRESENT_SGSR", /* SGSR 1 as the present's scaling step (vka_present.c sgsr_copy) */
                                     "DM_VK_PICTURE_ASPECT", "DM_VK_SWAP_RB", /* the present (vka_present.c) */ "DM_VK_SKIP_FS", "DM_VK_BISECT", "DM_VK_BIND_LOG", "DM_VK_DRAW_SKIP_KEY",
                                     "DM_VK_DISPATCH_SKIP", "DM_VK_DISPATCH_SKIP_KEY", "DM_VK_PEEK_DUMP", /* the draw and dispatch diagnostics (vka_draw.c) */
                                     "DM_PROBE_LIVE", "DM_PROBE_WATCH", /* with DM_DEVTOOLS=1 (probe.c probe_live) */ "DM_DRS", /* the next decision (probe.c drs_clamp) */
                                     "DM_DBFZ_CAM_LOG", "DM_DBFZ_COVER", "DM_DBFZ_CS_D1", "DM_DBFZ_CS_D2", "DM_DBFZ_CS_BACK", "DM_DBFZ_CS_SHIFT", "DM_DBFZ_UI", "DM_DBFZ_UI_LOG",
                                     "DM_DBFZ_VSCAM", /* the DRAGON BALL FighterZ mod (engine/mods/dbfz/dbfz_aspect.c, through dm_mod.h env_str) */ NULL};   // (the Upscaler: the in-game panel sends the first, second and fourth)
static int in(const char *const *t, const char *k) { for (; *t; t++) if (!strcmp(*t, k)) return 1; return 0; }

void dm_gfx_ctl_env(const char *key, const char *val) {   // the control thread
    int q = vka_ctlenv_queue(&g_sw, key, val);
    if (q < 0) { VLOG("ctl: env %s: key or value too long", key); return; }
    if (!q) { VRED("ctl: env %s=%s dropped: %d other switches are queued for the next frame already (frame %llu now)", key, val, VKA_CTLENV_N, (unsigned long long)vka_frame()); return; }
    atomic_store(&g_pend_frame, vka_frame()); atomic_store(&g_pending, 1);
    VLOG("ctl: env %s=%s queued for the next frame (frame %llu now)", key, val, (unsigned long long)vka_frame());
}
// Frame generation's settings as last asked for, by the in-game panel (nxhost_framegen_request) or a control line; at first the start's (DM_LSFG, DM_LSFG_MULT,
// DM_LSFG_TARGET, DM_LSFG_FLOW with vka_framegen.c's defaults). A control line changes only the settings it names, the others stay as the panel set them
static struct { int init, on, mult, target, flow; } g_fg; static pthread_mutex_t g_fgmu = PTHREAD_MUTEX_INITIALIZER;
static int fg_num(const char *k, int def) { char b[64]; return str_get(k, b, sizeof b) ? atoi(b) : def; }
static void fg_init_locked(void) {
    if (g_fg.init) return;
    g_fg.init = 1; g_fg.on = fg_num("DM_LSFG", 0) != 0; g_fg.mult = fg_num("DM_LSFG_MULT", 2); g_fg.target = fg_num("DM_LSFG_TARGET", 0); g_fg.flow = fg_num("DM_LSFG_FLOW", 75);
}

static int lsfg_int(const char *k, int def) { char b[64]; return str_get(k, b, sizeof b) ? atoi(b) : def; }

#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
static uint32_t ctl_f32_bits(float v) {
    uint32_t bits = 0;
    memcpy(&bits, &v, sizeof bits);
    return bits;
}

static bool ctl_parse_bool(const char *val, bool def) {
    if (!val || !*val) return def;
    if (!strcasecmp(val, "0") || !strcasecmp(val, "false") || !strcasecmp(val, "off") || !strcasecmp(val, "no")) return false;
    return true;
}

static uint32_t ctl_parse_u32(const char *val, uint32_t def) {
    if (!val || !*val) return def;
    long v = strtol(val, NULL, 10);
    return v < 0 ? 0u : (uint32_t)v;
}

static uint32_t ctl_parse_f32_bits(const char *val, float def) {
    if (!val || !*val) return ctl_f32_bits(def);
    return ctl_f32_bits(strtof(val, NULL));
}

static void ctl_sync_live_key(struct PnLiveControls *live, const char *key, const char *val) {
    if (!live || !key) return;
    if (!strcmp(key, "DM_FPS_LIMIT")) {
        atomic_store_explicit(&live->fps_limit, ctl_parse_u32(val, 0u), memory_order_release);
    } else if (!strcmp(key, "DM_FPS_TARGET")) {
        atomic_store_explicit(&live->fps_target, ctl_parse_u32(val, 0u), memory_order_release);
    } else if (!strcmp(key, "DM_FPS_HOLD")) {
        atomic_store_explicit(&live->fps_hold, ctl_parse_bool(val, true), memory_order_release);
    } else if (!strcmp(key, "DM_FPS_HOLD60")) {
        atomic_store_explicit(&live->fps_hold60, ctl_parse_bool(val, false), memory_order_release);
    } else if (!strcmp(key, "DM_FPS_DECOUPLE")) {
        atomic_store_explicit(&live->fps_decouple, ctl_parse_bool(val, true), memory_order_release);
    } else if (!strcmp(key, "DM_LSFG")) {
        atomic_store_explicit(&live->lsfg_enabled, ctl_parse_bool(val, false), memory_order_release);
    } else if (!strcmp(key, "DM_LSFG_MULT")) {
        uint32_t m = ctl_parse_u32(val, 2u);
        if (m < 2u) m = 2u;
        if (m > 4u) m = 4u;
        atomic_store_explicit(&live->lsfg_mult, m, memory_order_release);
    } else if (!strcmp(key, "DM_LSFG_TARGET")) {
        atomic_store_explicit(&live->lsfg_target, ctl_parse_u32(val, 0u), memory_order_release);
    } else if (!strcmp(key, "DM_LSFG_FLOW")) {
        uint32_t fl = (val && *val) ? ctl_parse_u32(val, 0u) : 0u;   // unset: auto (vka_framegen.c takes the HAL's value, lowered when warm)
        if (fl > 0u) {
            if (fl < 25u) fl = 25u;
            if (fl > 100u) fl = 100u;
        }
        atomic_store_explicit(&live->lsfg_flow_pct, fl, memory_order_release);
    } else if (!strcmp(key, "DM_LSFG_MIN_FPS")) {
        atomic_store_explicit(&live->lsfg_min_fps, ctl_parse_u32(val, 30u), memory_order_release);
    } else if (!strcmp(key, "DM_VK_FSR")) {
        atomic_store_explicit(&live->fsr_enabled, ctl_parse_bool(val, false), memory_order_release);
    } else if (!strcmp(key, "DM_VK_FSR_SHARP")) {
        atomic_store_explicit(&live->fsr_sharp_stops_bits, ctl_parse_f32_bits(val, 0.25f), memory_order_release);
    } else if (!strcmp(key, "DM_VK_FSR3_SHARP")) {
        atomic_store_explicit(&live->fsr3_sharp_bits, ctl_parse_f32_bits(val, 0.5f), memory_order_release);
    } else if (!strcmp(key, "DM_VK_NDSR")) {
        atomic_store_explicit(&live->ndsr_mode, ctl_parse_u32(val, 4u), memory_order_release);
    } else if (!strcmp(key, "DM_VK_NDSR_SHARP")) {
        atomic_store_explicit(&live->ndsr_sharp_stops_bits, ctl_parse_f32_bits(val, 0.25f), memory_order_release);
    } else if (!strcmp(key, "DM_VK_NDSR_INPUT")) {
        uint32_t m = 0u;
        if (val && *val) {
            if (!strcasecmp(val, "linear") || !strcmp(val, "1")) m = 1u;
            else if (!strcasecmp(val, "sqrt") || !strcmp(val, "2")) m = 2u;
        }
        atomic_store_explicit(&live->ndsr_input_mode, m, memory_order_release);
    } else if (!strcmp(key, "DM_VK_GSR2_CLARITY")) {
        atomic_store_explicit(&live->gsr2_clarity, ctl_parse_u32(val, 2u), memory_order_release);
    } else if (!strcmp(key, "DM_VK_DLSS")) {
        bool on = ctl_parse_bool(val, false);
        int32_t mode = 3;
        if (val && *val) {
            if (!strcasecmp(val, "true") || !strcasecmp(val, "on") || !strcasecmp(val, "yes")) mode = 1;
            else if (!strcasecmp(val, "false") || !strcasecmp(val, "off") || !strcasecmp(val, "no")) mode = 0;
            else mode = (int32_t)strtod(val, NULL);
        }
        atomic_store_explicit(&live->dlss_enabled, on, memory_order_release);
        atomic_store_explicit(&live->dlss_mode, mode, memory_order_release);
    } else if (!strcmp(key, "DM_VK_DLSS_SHARP")) {
        atomic_store_explicit(&live->dlss_sharp, ctl_parse_u32(val, 15u), memory_order_release);
    } else if (!strcmp(key, "DM_VK_PRESENT_NEAREST")) {
        atomic_store_explicit(&live->present_nearest, ctl_parse_bool(val, false), memory_order_release);
    } else if (!strcmp(key, "DM_VK_PRESENT_SGSR")) {
        atomic_store_explicit(&live->present_sgsr, ctl_parse_bool(val, false), memory_order_release);
    } else if (!strcmp(key, "DM_VK_CRT")) {
        atomic_store_explicit(&live->crt_mode, ctl_parse_u32(val, 0u), memory_order_release);
    } else if (!strcmp(key, "DM_VK_CRT_LINES")) {
        atomic_store_explicit(&live->crt_lines_bits, ctl_parse_f32_bits(val, 0.0f), memory_order_release);
    } else if (!strcmp(key, "DM_VK_OVERLAY")) {
        atomic_store_explicit(&live->overlay_visible, ctl_parse_bool(val, true), memory_order_release);
    } else if (!strcmp(key, "DM_VK_STRETCH")) {
        atomic_store_explicit(&live->picture_stretch, ctl_parse_bool(val, false), memory_order_release);
    } else if (!strcmp(key, "DM_VK_PICTURE_SIZE")) {
        uint32_t ps = ctl_parse_u32(val, 100u);
        if (ps < 50u) ps = 50u;
        if (ps > 100u) ps = 100u;
        atomic_store_explicit(&live->picture_size_pct, ps, memory_order_release);
    } else if (!strcmp(key, "DM_VK_PICTURE_ASPECT")) {
        uint32_t packed = 0u;
        int aw = 0, ah = 0;
        if (val && *val && sscanf(val, "%d:%d", &aw, &ah) == 2 && aw > 0 && ah > 0) {
            packed = (((uint32_t)aw & 0xFFFFu) << 16) | ((uint32_t)ah & 0xFFFFu);
        }
        atomic_store_explicit(&live->picture_aspect_packed, packed, memory_order_release);
    } else if (!strcmp(key, "DM_VK_PRETRANSFORM")) {
        atomic_store_explicit(&live->pretransform, ctl_parse_bool(val, true), memory_order_release);
    } else if (!strcmp(key, "DM_VK_PRESENT_DEADLINE")) {
        atomic_store_explicit(&live->present_deadline, ctl_parse_bool(val, true), memory_order_release);
    } else if (!strcmp(key, "DM_DRS")) {
        uint32_t packed = 0u;
        int lo = 0, hi = 0;
        if (val && *val && sscanf(val, "%d,%d", &lo, &hi) == 2 && lo > 0 && hi > 0) {
            packed = (((uint32_t)lo & 0xFFFFu) << 16) | ((uint32_t)hi & 0xFFFFu);
        }
        atomic_store_explicit(&live->drs_range_packed, packed, memory_order_release);
    } else if (!strcmp(key, "DM_DYNAMIC_RESOLUTION")) {
        atomic_store_explicit(&live->dynamic_resolution, ctl_parse_bool(val, false), memory_order_release);
    } else if (!strcmp(key, "DM_OPMODE")) {
        uint32_t op = 0u;
        if (val && *val) {
            if (!strcasecmp(val, "handheld") || !strcmp(val, "1")) op = 1u;
            else if (!strcasecmp(val, "docked") || !strcmp(val, "2")) op = 2u;
            else if (!strcasecmp(val, "auto") || !strcmp(val, "0")) op = 0u;
            else op = ctl_parse_u32(val, 0u);
        }
        atomic_store_explicit(&live->opmode, op, memory_order_release);
    } else if (!strcmp(key, "DM_RUMBLE")) {
        atomic_store_explicit(&live->rumble_enabled, ctl_parse_bool(val, true), memory_order_release);
    } else if (!strcmp(key, "DM_RUMBLE_GAIN")) {
        atomic_store_explicit(&live->rumble_gain_bits, ctl_parse_f32_bits(val, 1.0f), memory_order_release);
    } else if (!strcmp(key, "DM_PAD_DEADZONE")) {
        atomic_store_explicit(&live->pad_deadzone_bits, ctl_parse_f32_bits(val, 0.1f), memory_order_release);
    } else if (!strcmp(key, "DM_PAD_ANTI_DEADZONE")) {
        float l = 0.0f, r = 0.0f;
        if (val && *val) {
            int cnt = sscanf(val, "%f,%f", &l, &r);
            if (cnt == 1) r = l;
        }
        atomic_store_explicit(&live->pad_anti_deadzone_l_bits, ctl_f32_bits(l), memory_order_release);
        atomic_store_explicit(&live->pad_anti_deadzone_r_bits, ctl_f32_bits(r), memory_order_release);
    } else if (!strcmp(key, "DM_PAD_LABELLED")) {
        atomic_store_explicit(&live->pad_labelled, ctl_parse_bool(val, false), memory_order_release);
    } else if (!strcmp(key, "DM_MOTION")) {
        atomic_store_explicit(&live->motion_enabled, ctl_parse_bool(val, true), memory_order_release);
    } else if (!strcmp(key, "DM_PAD_MOTION")) {
        atomic_store_explicit(&live->pad_motion_enabled, ctl_parse_bool(val, true), memory_order_release);
    } else if (!strcmp(key, "DM_MOTION_SENS")) {
        atomic_store_explicit(&live->motion_sens_bits, ctl_parse_f32_bits(val, 1.0f), memory_order_release);
    } else {
        pn_live_controls_apply_kv(live, key, val);
    }
    {
        static const struct { const char *name; PnConfigStrId id; } k_live_str_map[] = {
            {"DM_VK_DRAW_SKIP_KEY", PnConfigStrId_DrawSkipKey},
            {"DM_VK_BIND_LOG", PnConfigStrId_BindLog},
            {"DM_VK_DISPATCH_SKIP_KEY", PnConfigStrId_DispatchSkipKey},
            {"DM_VK_TEX_STATS_TABLE", PnConfigStrId_TexStatsTable},
            {"DM_VK_BISECT", PnConfigStrId_Bisect},
            {"DM_VK_SKIP_FS", PnConfigStrId_SkipFs},
            {"DM_VK_DISPATCH_SKIP", PnConfigStrId_DispatchSkip},
            {"DM_VK_NANSCAN_DUMP", PnConfigStrId_NanscanDump},
            {"DM_VK_RT_LOG", PnConfigStrId_RtLog},
            {"DM_VK_PICTURE_ASPECT", PnConfigStrId_PictureAspect},
            {"DM_VK_NDSR_INPUT", PnConfigStrId_NdsrInput},
            {"DM_VK_GPU_FLOOR_VIA", PnConfigStrId_GpuFloorVia},
            {"DM_VK_PLACE_JOIN_MB", PnConfigStrId_PlaceJoinMb},
            {"DM_VK_TEX_STATS", PnConfigStrId_TexStats},
            {"DM_VK_FSR3_OUT", PnConfigStrId_Fsr3Out},
        };
        for (size_t i = 0; i < sizeof k_live_str_map / sizeof k_live_str_map[0]; i++) {
            if (!strcmp(key, k_live_str_map[i].name)) {
                pn_rt_config_set_live_str(k_live_str_map[i].id, val);
                break;
            }
        }
    }
}

static void ctl_sync_live_all(void) {
    struct PnLiveControls *live = vka_rt_live();
    if (!live) return;
    static const char *const k_live_keys[] = {
        "DM_FPS_LIMIT", "DM_FPS_TARGET", "DM_FPS_HOLD", "DM_FPS_HOLD60", "DM_FPS_DECOUPLE",
        "DM_LSFG", "DM_LSFG_MULT", "DM_LSFG_TARGET", "DM_LSFG_FLOW", "DM_LSFG_MIN_FPS",
        "DM_VK_FSR", "DM_VK_FSR_SHARP", "DM_VK_FSR3_SHARP", "DM_VK_NDSR", "DM_VK_NDSR_SHARP",
        "DM_VK_NDSR_INPUT", "DM_VK_GSR2_CLARITY", "DM_VK_DLSS", "DM_VK_DLSS_SHARP",
        "DM_VK_PRESENT_NEAREST", "DM_VK_PRESENT_SGSR", "DM_VK_CRT", "DM_VK_CRT_LINES",
        "DM_VK_OVERLAY", "DM_VK_STRETCH", "DM_VK_PICTURE_SIZE", "DM_VK_PICTURE_ASPECT",
        "DM_VK_PRETRANSFORM", "DM_VK_PRESENT_DEADLINE", "DM_DRS", "DM_DYNAMIC_RESOLUTION",
        "DM_OPMODE", "DM_RUMBLE", "DM_RUMBLE_GAIN", "DM_PAD_DEADZONE", "DM_PAD_ANTI_DEADZONE",
        "DM_PAD_LABELLED", "DM_MOTION", "DM_PAD_MOTION", "DM_MOTION_SENS",
    };
    pn_live_controls_sync_env(live);
    char buf[1024];
    for (size_t i = 0; i < sizeof k_live_keys / sizeof k_live_keys[0]; i++) {
        int set = str_get(k_live_keys[i], buf, sizeof buf);
        ctl_sync_live_key(live, k_live_keys[i], set ? buf : NULL);
    }
    static const struct { const char *name; PnConfigStrId id; } k_all_live_strs[] = {
        {"DM_VK_DRAW_SKIP_KEY", PnConfigStrId_DrawSkipKey},
        {"DM_VK_BIND_LOG", PnConfigStrId_BindLog},
        {"DM_VK_DISPATCH_SKIP_KEY", PnConfigStrId_DispatchSkipKey},
        {"DM_VK_TEX_STATS_TABLE", PnConfigStrId_TexStatsTable},
        {"DM_VK_BISECT", PnConfigStrId_Bisect},
        {"DM_VK_SKIP_FS", PnConfigStrId_SkipFs},
        {"DM_VK_DISPATCH_SKIP", PnConfigStrId_DispatchSkip},
        {"DM_VK_NANSCAN_DUMP", PnConfigStrId_NanscanDump},
        {"DM_VK_RT_LOG", PnConfigStrId_RtLog},
        {"DM_VK_PICTURE_ASPECT", PnConfigStrId_PictureAspect},
        {"DM_VK_NDSR_INPUT", PnConfigStrId_NdsrInput},
        {"DM_VK_GPU_FLOOR_VIA", PnConfigStrId_GpuFloorVia},
        {"DM_VK_PLACE_JOIN_MB", PnConfigStrId_PlaceJoinMb},
        {"DM_VK_TEX_STATS", PnConfigStrId_TexStats},
        {"DM_VK_FSR3_OUT", PnConfigStrId_Fsr3Out},
    };
    for (size_t i = 0; i < sizeof k_all_live_strs / sizeof k_all_live_strs[0]; i++) {
        int set = str_get(k_all_live_strs[i].name, buf, sizeof buf);
        pn_rt_config_set_live_str(k_all_live_strs[i].id, set ? buf : NULL);
    }
    atomic_fetch_add_explicit(&live->generation, 1u, memory_order_acq_rel);
}
#else
static void ctl_sync_live_all(void) {}
#endif

__attribute__((visibility("default"))) void nxhost_framegen_request(int on, int multiplier, int target_rate, int flow_pct) {   // the in-game panel (nxlaunch.c frameGenSet)
    pthread_mutex_lock(&g_fgmu); fg_init_locked(); g_fg.on = on != 0; g_fg.mult = multiplier; g_fg.target = target_rate; g_fg.flow = flow_pct;
    nxhost_framegen_set(on, multiplier, target_rate, flow_pct);   // under g_fgmu, as apply: the two set in the order they took the lock
    pthread_mutex_unlock(&g_fgmu);
}
static int fg_line(const vka_ctlenv_line *l) {   // under g_fgmu: 1 = a frame generation setting, taken into g_fg ("env KEY=": the setting's default)
    int *f = !strcmp(l->key, "DM_LSFG") ? &g_fg.on : !strcmp(l->key, "DM_LSFG_MULT") ? &g_fg.mult : !strcmp(l->key, "DM_LSFG_TARGET") ? &g_fg.target
           : !strcmp(l->key, "DM_LSFG_FLOW") ? &g_fg.flow : NULL;
    if (!f) return 0;
    *f = l->val[0] ? atoi(l->val) : f == &g_fg.mult ? 2 : f == &g_fg.flow ? 75 : 0;
    if (f == &g_fg.on) *f = *f != 0;
    return 1;
}
static void apply(void) {
    static vka_ctlenv_line p[VKA_CTLENV_N]; static int st[VKA_CTLENV_N];   // apply runs under the submit lock: one caller at a time
    int n = vka_ctlenv_apply(&g_sw, p, st), lsfg = 0;   // the override table only: the process environment is not changed (vka_ctlenv.h)
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
    { struct PnLiveControls *live_ = vka_rt_live();
      if (live_) for (int i = 0; i < n; i++) ctl_sync_live_key(live_, p[i].key, p[i].val); }
#endif
    pthread_mutex_lock(&g_fgmu);
    fg_init_locked();
    for (int i = 0; i < n; i++) {
        if (!st[i]) { VRED("ctl: env %s=%s dropped: %d switches are set live already", p[i].key, p[i].val, VKA_CTLENV_N); continue; }
        lsfg |= fg_line(&p[i]);
        const char *kind = in(g_restart, p[i].key) ? "restart only: takes effect at the next start" : in(g_live, p[i].key) ? "live"
                         : "not in the live table: live where its reader uses vka_env_str, VKA_ENV or VKA_ENV_STR; a getenv reader takes it at the next start";
        VLOG("ctl: env %s=%s applied at frame %llu (%s)", p[i].key, p[i].val, (unsigned long long)vka_frame(), kind);
    }
    // set under g_fgmu (it only stores atomics and logs): a panel request between unlocking and setting would otherwise be overwritten with these older settings
    if (lsfg) nxhost_framegen_set(g_fg.on, g_fg.mult, g_fg.target, g_fg.flow);
    pthread_mutex_unlock(&g_fgmu);
    atomic_fetch_add(&vka_env_gen, 1);   // the present reads DM_VK_PRETRANSFORM through VKA_ENV and makes a new swapchain when it changed (vka_present.c)
}
void vka_ctl_sub(void) {   // gpb_sub_begin: the submit lock is held, no submission is being recorded
    if (!atomic_load_explicit(&g_pending, memory_order_relaxed) || vka_frame() == atomic_load(&g_pend_frame)) return;
    atomic_store(&g_pending, 0);
    apply();
}

// ---------- Frame statistics: capture and stats ----------
extern uint64_t vka_n_rp, vka_n_bar, vka_n_sbar;   // vka_draw.c, vka_tex.c (vka_n_sbar)
void vka_exec_counts(uint64_t *ops, uint64_t *subs, uint64_t *rec_ns);   // vka_exec.c
double gpb_gpu_ms(uint64_t f);
enum { NREC = 128 };
typedef struct { uint64_t frame, t, draws, skipped, disp, rp, bar, ops, subs, rec_ns; } frec;   // counters at the start of frame
static frec g_rec[NREC];
static _Atomic long g_capture; static uint64_t g_cap_from, g_cap_to; static _Atomic int g_stats;
static void snap(frec *r, uint64_t f) {
    r->frame = f; r->t = now_ns(); uint64_t pipes; vka_draw_stats(&r->draws, &r->skipped, &r->disp, &pipes);
    r->rp = vka_n_rp; r->bar = vka_n_bar + vka_n_sbar; vka_exec_counts(&r->ops, &r->subs, &r->rec_ns);   // total barriers
}
static void cap_line(uint64_t f) {   // frame f, once its GPU time is in (8 frames on)
    const frec *a = &g_rec[f % NREC], *b = &g_rec[(f + 1) % NREC];
    if (a->frame != f || b->frame != f + 1) return;
    VLOG("ctl: capture frame %llu: %.2f ms, %llu draws (%llu skipped), %llu dispatches, %llu render passes, %llu full barriers, %llu clears / copies, %llu submissions; recording %.2f ms, GPU %.2f ms",
         (unsigned long long)f, (b->t - a->t) / 1e6, (unsigned long long)(b->draws - a->draws), (unsigned long long)(b->skipped - a->skipped), (unsigned long long)(b->disp - a->disp),
         (unsigned long long)(b->rp - a->rp), (unsigned long long)(b->bar - a->bar), (unsigned long long)(b->ops - a->ops), (unsigned long long)(b->subs - a->subs),
         (b->rec_ns - a->rec_ns) / 1e6, gpb_gpu_ms(f));
}
static void stats_line(uint64_t f) {
    int n = 60; while (n > 1 && g_rec[(f - (uint64_t)n) % NREC].frame != f - (uint64_t)n) n--;
    const frec *a = &g_rec[(f - (uint64_t)n) % NREC], *b = &g_rec[f % NREC];
    double k = n, gpu = 0; int ng = 0;
    for (uint64_t i = f - (uint64_t)n; i < f; i++) { double g = gpb_gpu_ms(i); if (g >= 0) { gpu += g; ng++; } }
    float fps[5] = {0}; nxhost_fps(fps, 5); uint64_t peak, placed = vka_mem_placed_bytes(&peak), img_gw; int img_n; uint64_t img = vka_tex_mem(&img_n, &img_gw);
    char sw[600] = ""; size_t sn = 0;
    pthread_mutex_lock(&g_sw.mu);
    for (int i = 0; i < g_sw.novr && sn < sizeof sw; i++) sn += (size_t)snprintf(sw + sn, sizeof sw - sn, " %s=%s", g_sw.ovr[i].key, g_sw.ovr[i].set ? g_sw.ovr[i].val : "(unset)");
    pthread_mutex_unlock(&g_sw.mu);
    VLOG("ctl: stats at frame %llu, last %d frames: %.1f fps (%.1f presented), %.2f ms a frame; per frame %.0f draws (%.0f skipped), %.0f dispatches, %.0f render passes, %.0f full barriers, "
         "%.0f clears / copies, %.1f submissions, recording %.2f ms, GPU %.2f ms (%d frames); placed memory %.0f MB (peak %.0f); images %.0f MB (%d; GPU-written %.0f MB, from storage %.0f MB); switches set live:%s",
         (unsigned long long)f, n, fps[0], fps[1], (b->t - a->t) / 1e6 / k, (b->draws - a->draws) / k, (b->skipped - a->skipped) / k, (b->disp - a->disp) / k, (b->rp - a->rp) / k,
         (b->bar - a->bar) / k, (b->ops - a->ops) / k, (b->subs - a->subs) / k, (b->rec_ns - a->rec_ns) / 1e6 / k, ng ? gpu / ng : -1.0, ng, placed / 1e6, peak / 1e6, img / 1e6, img_n, img_gw / 1e6, (img - img_gw) / 1e6, sn ? sw : " none");
    { char ab[400]; vka_tex_alias_stats(ab, sizeof ab); VLOG("ctl: %s", ab); }
    { char cb[700]; vka_tex_cache_stats(cb, sizeof cb); VLOG("ctl: %s", cb); }
    VLOG("ctl: shader images in their declared format: %u shaders, %u bindings in their own format instead", vka_shader_imgdecl_count(), vka_draw_imgdecl_fallbacks());   // the exact total (vka_shader.c)
    VLOG("ctl: dynamic texture handles: %u shaders proven to read them from c2's tables (loaded), %u not proven (refused)", vka_shader_dyn_count(1), vka_shader_dyn_count(0));   // vka_shader.c dyn_refusal
    { unsigned fm, fr; vka_shader_imgfloat_counts(&fm, &fr); VLOG("ctl: integer storage images read as float images: %u compute modules made, %u refused (DM_VK_IMG_FLOAT)", fm, fr); }
    { char im[600]; vka_imem_stats(im, sizeof im); VLOG("ctl: %s", im); }
    { char bs[1000]; vka_tex_big_stats(bs, sizeof bs); if (bs[0]) VLOG("ctl: %s", bs); }
    { char ss[300]; vka_tex_soft_stats(ss, sizeof ss); VLOG("ctl: %s", ss); }
    vka_tex_kind_log();
}
void vka_ctl_frame(uint64_t f) {   // gpb_set_frame: frame f begins
    snap(&g_rec[f % NREC], f);
    long c = atomic_load_explicit(&g_capture, memory_order_relaxed);
    if (c > 0) { if (!g_cap_from) { g_cap_from = f; g_cap_to = f + (uint64_t)c; VLOG("ctl: capture of frames %llu-%llu begins", (unsigned long long)f, (unsigned long long)(g_cap_to - 1)); } atomic_store(&g_capture, 0); }
    if (g_cap_from && f >= 9 && f - 9 >= g_cap_from) {   // GPU time is in 8 frames late
        cap_line(f - 9);
        if (f - 9 + 1 >= g_cap_to) { VLOG("ctl: capture done"); g_cap_from = g_cap_to = 0; }
    }
    if (atomic_exchange_explicit(&g_stats, 0, memory_order_relaxed)) stats_line(f);
}

// ---------- Screenshot ----------
// The present thread copies the window texture's crop into a host-visible buffer in the present's command buffer (vka_ctl_shot_record), waits for that submission and hands the
// texels to a thread that writes the PNG (zlib, the NDK's)
static pthread_mutex_t g_smu = PTHREAD_MUTEX_INITIALIZER;
static char g_shot_path[1024]; static _Atomic int g_shot_want;
static VkBuffer g_sbuf; static VkDeviceMemory g_smem; static void *g_smap; static VkDeviceSize g_ssize;
static struct { int on, w, h, fmt, flip; uint64_t frame; } g_rec_shot;
static char g_ctl_dir[1024];
static void ctl_dir(void) {
    if (g_ctl_dir[0]) return;
    const char *c = pn_env_get("DM_CTL");
    const char *home = pn_env_get("HOME");
    snprintf(g_ctl_dir, sizeof g_ctl_dir, "%s", c && *c ? c : home && *home ? home : "/data/local/tmp/x");
    char *s = strrchr(g_ctl_dir, '/'); if (s) *s = 0;
}
void dm_gfx_shot_at(long k, const char *path) {   // the Mac's "shot <path>" too (k: frames ahead; the next frame here)
    (void)k; pthread_mutex_lock(&g_smu); snprintf(g_shot_path, sizeof g_shot_path, "%s", path ? path : ""); pthread_mutex_unlock(&g_smu); atomic_store(&g_shot_want, 1);
}
static int shot_buf(VkDeviceSize n) {
    if (g_ssize >= n) return 1;
    if (g_sbuf) { vk.vkDestroyBuffer(V.dev, g_sbuf, NULL); vk.vkFreeMemory(V.dev, g_smem, NULL); g_sbuf = VK_NULL_HANDLE; g_smem = VK_NULL_HANDLE; g_ssize = 0; }
    VkBufferCreateInfo bi = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = n, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
    if (vk.vkCreateBuffer(V.dev, &bi, NULL, &g_sbuf)) return 0;
    VkMemoryRequirements mr; vk.vkGetBufferMemoryRequirements(V.dev, g_sbuf, &mr);
    uint32_t t = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT, 0);
    if (t == UINT32_MAX) t = vka_mem_type(mr.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0);
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = mr.size, .memoryTypeIndex = t};
    if (t == UINT32_MAX || vk.vkAllocateMemory(V.dev, &ai, NULL, &g_smem) || vk.vkBindBufferMemory(V.dev, g_sbuf, g_smem, 0) || vk.vkMapMemory(V.dev, g_smem, 0, VK_WHOLE_SIZE, 0, &g_smap)) {
        if (g_smem) vk.vkFreeMemory(V.dev, g_smem, NULL);
        vk.vkDestroyBuffer(V.dev, g_sbuf, NULL); g_sbuf = VK_NULL_HANDLE; g_smem = VK_NULL_HANDLE; return 0;
    }
    g_ssize = n; return 1;
}
static int shot_bpp(VkFormat f) {
    switch (f) {
    case VK_FORMAT_R8G8B8A8_UNORM: case VK_FORMAT_R8G8B8A8_SRGB: case VK_FORMAT_B8G8R8A8_UNORM: case VK_FORMAT_B8G8R8A8_SRGB: case VK_FORMAT_A2B10G10R10_UNORM_PACK32: return 4;
    case VK_FORMAT_R16G16B16A16_SFLOAT: return 8;
    default: return 0;
    }
}
void vka_ctl_shot_record(VkCommandBuffer cb, vka_img *im, VkFormat fmt, int cx, int cy, int cw, int ch) {   // present thread, before vkEndCommandBuffer
    g_rec_shot.on = 0;
    if (!atomic_load_explicit(&g_shot_want, memory_order_relaxed) || !im || !im->inited) return;
    atomic_store(&g_shot_want, 0);
    { char sp[64]; void vka_tex_dump_record(VkCommandBuffer, const char *); if (vka_env_str("DM_VK_IMG_DUMP", sp, sizeof sp)) vka_tex_dump_record(cb, sp); }   // DM_VK_IMG_DUMP (vka_tex_desc.c)
    if (!fmt) fmt = im->f.vk;   // the window texture's format (vka_present.c present_fmt): the copy gives the bits, read in that format
    int bpp = shot_bpp(fmt);
    if (!bpp || im->samples != 1 || im->aspect != VK_IMAGE_ASPECT_COLOR_BIT) { VLOG("ctl: screenshot: the window texture's format %d is not one the writer takes (RGBA8, BGRA8, RGB10A2, RGBA16F)", im->f.vk); return; }
    if (cx < 0 || cy < 0 || cw <= 0 || ch <= 0 || (uint32_t)(cx + cw) > im->w || (uint32_t)(cy + ch) > im->h) { cx = cy = 0; cw = (int)im->w; ch = (int)im->h; }
    if (!shot_buf((VkDeviceSize)cw * ch * bpp)) { VLOG("ctl: screenshot: no host-visible buffer of %d x %d", cw, ch); return; }
    vka_barrier(cb);
    VkBufferImageCopy r = {0, 0, 0, {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, {cx, cy, 0}, {(uint32_t)cw, (uint32_t)ch, 1}};
    vk.vkCmdCopyImageToBuffer(cb, im->img, VK_IMAGE_LAYOUT_GENERAL, g_sbuf, 1, &r);
    VkMemoryBarrier mb = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
    vk.vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &mb, 0, NULL, 0, NULL);
    g_rec_shot.on = 1; g_rec_shot.w = cw; g_rec_shot.h = ch; g_rec_shot.fmt = fmt; g_rec_shot.flip = vka_present_origin_ll(); g_rec_shot.frame = vka_frame();   // the presented window's origin
}
typedef struct { uint8_t *rgb; int w, h; char path[1100]; uint64_t frame; } shot_job;
static void put32(uint8_t *p, uint32_t v) { p[0] = v >> 24; p[1] = v >> 16; p[2] = v >> 8; p[3] = v; }
static void chunk(FILE *f, const char *type, const uint8_t *d, uint32_t n) {
    uint8_t h[8]; put32(h, n); memcpy(h + 4, type, 4); fwrite(h, 1, 8, f); if (n) fwrite(d, 1, n, f);
    uLong c = crc32(0, (const Bytef *)type, 4); if (n) c = crc32(c, d, n); uint8_t cc[4]; put32(cc, (uint32_t)c); fwrite(cc, 1, 4, f);
}
static void *shot_main(void *arg) {
    shot_job *j = arg; pthread_setname_np(pthread_self(), "vk-shot");
    size_t row = (size_t)j->w * 3 + 1, raw = row * (size_t)j->h; uLongf zn = compressBound((uLong)raw);
    uint8_t *flt = malloc(raw), *z = malloc(zn); FILE *f = NULL;
    if (flt && z) {
        for (int y = 0; y < j->h; y++) { flt[row * y] = 0; memcpy(flt + row * y + 1, j->rgb + (size_t)y * j->w * 3, (size_t)j->w * 3); }
        if (compress2(z, &zn, flt, (uLong)raw, 3) == Z_OK && (f = fopen(j->path, "wb"))) {
            static const uint8_t sig[8] = {0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n'}; fwrite(sig, 1, 8, f);
            uint8_t ih[13]; put32(ih, (uint32_t)j->w); put32(ih + 4, (uint32_t)j->h); ih[8] = 8; ih[9] = 2; ih[10] = ih[11] = ih[12] = 0;
            chunk(f, "IHDR", ih, 13); chunk(f, "IDAT", z, (uint32_t)zn); chunk(f, "IEND", NULL, 0);
            fclose(f); chmod(j->path, 0644);
            VLOG("ctl: screenshot of frame %llu, %dx%d → %s", (unsigned long long)j->frame, j->w, j->h, j->path);
        } else VLOG("ctl: screenshot: cannot write %s", j->path);
    }
    free(flt); free(z); free(j->rgb); free(j); return NULL;
}
static uint8_t half8(uint16_t h) {   // an RGBA16F channel, clamped to [0, 1] and sRGB-encoded roughly (gamma 1/2.2)
    uint32_t e = h >> 10 & 31, m = h & 1023; if (h & 0x8000) return 0;
    float v = e == 0 ? m / 16777216.0f : e == 31 ? 1.0f : (1.0f + m / 1024.0f) * (float)(1u << e) / 32768.0f;
    if (!(v > 0)) return 0; if (v >= 1) return 255;
    return (uint8_t)(powf(v, 1 / 2.2f) * 255 + 0.5f);
}
void vka_ctl_shot_done(VkFence fence) {   // present thread, after the present's submission
    { void vka_tex_dump_done(VkFence, const char *); ctl_dir(); vka_tex_dump_done(fence, g_ctl_dir); }   // DM_VK_IMG_DUMP's files beside the screenshot
    if (!g_rec_shot.on) return;
    g_rec_shot.on = 0;
    if (vk.vkWaitForFences(V.dev, 1, &fence, VK_TRUE, 2000000000ull)) { VLOG("ctl: screenshot: the present's copy did not finish in 2 s"); return; }
    int w = g_rec_shot.w, h = g_rec_shot.h, fmt = g_rec_shot.fmt, swap_rb = vka_swap_rb();
    shot_job *j = calloc(1, sizeof *j); uint8_t *rgb = j ? malloc((size_t)w * h * 3) : NULL;
    if (!rgb) { free(j); return; }
    for (int y = 0; y < h; y++) {
        int sy = g_rec_shot.flip ? h - 1 - y : y; uint8_t *d = rgb + (size_t)y * w * 3;
        if (fmt == VK_FORMAT_R16G16B16A16_SFLOAT) {
            const uint16_t *s = (const uint16_t *)g_smap + (size_t)sy * w * 4;
            for (int x = 0; x < w; x++) {
                uint8_t r = half8(s[4 * x]), g = half8(s[4 * x + 1]), b = half8(s[4 * x + 2]);
                d[3 * x] = swap_rb ? b : r; d[3 * x + 1] = g; d[3 * x + 2] = swap_rb ? r : b;
            }
        } else {
            const uint8_t *s = (const uint8_t *)g_smap + (size_t)sy * w * 4;
            for (int x = 0; x < w; x++, s += 4) {
                if (fmt == VK_FORMAT_A2B10G10R10_UNORM_PACK32) {
                    uint32_t p; memcpy(&p, s, 4);
                    uint8_t r = (uint8_t)((p & 1023) >> 2), g = (uint8_t)((p >> 10 & 1023) >> 2), b = (uint8_t)((p >> 20 & 1023) >> 2);
                    d[3 * x] = swap_rb ? b : r; d[3 * x + 1] = g; d[3 * x + 2] = swap_rb ? r : b;
                } else if (fmt == VK_FORMAT_B8G8R8A8_UNORM || fmt == VK_FORMAT_B8G8R8A8_SRGB) {
                    d[3 * x] = swap_rb ? s[0] : s[2]; d[3 * x + 1] = s[1]; d[3 * x + 2] = swap_rb ? s[2] : s[0];
                } else {
                    d[3 * x] = swap_rb ? s[2] : s[0]; d[3 * x + 1] = s[1]; d[3 * x + 2] = swap_rb ? s[0] : s[2];
                }
            }
        }
    }
    j->rgb = rgb; j->w = w; j->h = h; j->frame = g_rec_shot.frame;
    pthread_mutex_lock(&g_smu);
    if (g_shot_path[0]) snprintf(j->path, sizeof j->path, "%s", g_shot_path);
    else { ctl_dir(); snprintf(j->path, sizeof j->path, "%s/ctl-shot-%llu.png", g_ctl_dir, (unsigned long long)j->frame); }
    pthread_mutex_unlock(&g_smu);
    pthread_t th; if (pthread_create(&th, NULL, shot_main, j)) { free(rgb); free(j); return; }
    pthread_detach(th);
}

// An RGB8 picture to a PNG, on the caller's thread (frame generation's DM_LSFG_DUMP); 1 = written
int vka_png_rgb(const char *path, const uint8_t *rgb, int w, int h) {
    size_t row = (size_t)w * 3 + 1, raw = row * (size_t)h; uLongf zn = compressBound((uLong)raw);
    uint8_t *flt = malloc(raw), *z = malloc(zn); FILE *f = NULL; int ok = 0;
    if (flt && z) {
        for (int y = 0; y < h; y++) { flt[row * y] = 0; memcpy(flt + row * y + 1, rgb + (size_t)y * w * 3, (size_t)w * 3); }
        if (compress2(z, &zn, flt, (uLong)raw, 1) == Z_OK && (f = fopen(path, "wb"))) {
            static const uint8_t sig[8] = {0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n'}; fwrite(sig, 1, 8, f);
            uint8_t ih[13]; put32(ih, (uint32_t)w); put32(ih + 4, (uint32_t)h); ih[8] = 8; ih[9] = 2; ih[10] = ih[11] = ih[12] = 0;
            chunk(f, "IHDR", ih, 13); chunk(f, "IDAT", z, (uint32_t)zn); chunk(f, "IEND", NULL, 0);
            fclose(f); chmod(path, 0644); ok = 1;
        }
    }
    free(flt); free(z); return ok;
}
const char *vka_ctl_dir(void) { ctl_dir(); return g_ctl_dir; }   // the folder of DM_CTL's file (the app's external files folder on Android)

// ---------- Commands ----------
int dm_gfx_ctl(const char *line) {   // the control thread (hle_hid.c ctl_main): 1 = a replay command, taken
    if (!strncmp(line, "capture", 7) && (!line[7] || line[7] == ' ')) {
        long n = line[7] ? atol(line + 8) : 60; if (n <= 0) n = 60; if (n > NREC - 16) n = NREC - 16;
        if (g_cap_from) { VLOG("ctl: capture: one is running (frames %llu-%llu)", (unsigned long long)g_cap_from, (unsigned long long)(g_cap_to - 1)); return 1; }
        atomic_store(&g_capture, n); VLOG("ctl: capture of the next %ld frames queued", n); return 1;
    }
    if (!strncmp(line, "screenshot", 10) && (!line[10] || line[10] == ' ')) {
        const char *p = line[10] ? line + 11 : ""; while (*p == ' ') p++;
        dm_gfx_shot_at(1, p); VLOG("ctl: screenshot of the next frame queued%s%s", *p ? " → " : "", p); return 1;
    }
    if (!strcmp(line, "stats")) { atomic_store(&g_stats, 1); return 1; }
    return 0;
}
