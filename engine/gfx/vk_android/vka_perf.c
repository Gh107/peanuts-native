// Android ADPF performance hint session shell (policy in crates/rt-gpu-hal/src/adpf.rs) and pace/longframe diagnostics.
// Entry points are looked up at run time: API 33 core, 34 setThreads, 35 reportActualWorkDuration2, 36 config/features.
#include "vka.h"
#include "vka_hal.h"
#include "../../include/pn_vk_backend.h"
#include "../../include/pn_scheduler.h"   // the pace line
#include <android/api-level.h>
#include <dlfcn.h>
#include <errno.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/system_properties.h>
#include <time.h>
#include <stdio.h>
#include <unistd.h>
#include <dirent.h>
#include <string.h>
#if defined(PN_HAS_RT_CONFIG) && PN_HAS_RT_CONFIG
#include "../../include/pn_engine_config.h"
#define PERF_CFG_BOOL(field, def) \
    ({ const struct PnEngineConfig *c_ = vka_rt_cfg(); c_ ? (c_->field ? 1 : 0) : (def); })
#define PERF_CFG_U32(field, def) \
    ({ const struct PnEngineConfig *c_ = vka_rt_cfg(); c_ ? c_->field : (def); })
#define PERF_LIVE_BOOL(field, def) \
    ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? (atomic_load_explicit(&l_->field, memory_order_relaxed) ? 1 : 0) : (def); })
#define PERF_LIVE_I32(field, def) \
    ({ struct PnLiveControls *l_ = vka_rt_live(); l_ ? atomic_load_explicit(&l_->field, memory_order_relaxed) : (def); })
#else
#define PERF_CFG_BOOL(field, def) (def)
#define PERF_CFG_U32(field, def) (def)
#define PERF_LIVE_BOOL(field, def) (def)
#define PERF_LIVE_I32(field, def) (def)
#endif
uint64_t vka_frame(void); double gpb_gpu_ms(uint64_t f);
typedef struct APerformanceHintManager APerformanceHintManager;
typedef struct APerformanceHintSession APerformanceHintSession;
static struct {
    APerformanceHintManager *(*get)(void);
    APerformanceHintSession *(*create)(APerformanceHintManager *, const int32_t *, size_t, int64_t);
    int (*target)(APerformanceHintSession *, int64_t);
    int (*report)(APerformanceHintSession *, int64_t);
    int (*threads)(APerformanceHintSession *, const int32_t *, size_t);
    void (*close)(APerformanceHintSession *);
    int64_t (*pref_rate)(APerformanceHintManager *);
    void *(*wd_create)(void); void (*wd_release)(void *); void (*wd_start)(void *, int64_t); void (*wd_total)(void *, int64_t); void (*wd_cpu)(void *, int64_t);
    void (*wd_gpu)(void *, int64_t); int (*report2)(APerformanceHintSession *, void *);
    void *(*cfg_create)(void); void (*cfg_release)(void *); void (*cfg_tids)(void *, const int32_t *, size_t); void (*cfg_target)(void *, int64_t); void (*cfg_pipeline)(void *, _Bool);
    int (*create_cfg)(APerformanceHintManager *, void *, APerformanceHintSession **); _Bool (*feature)(int);
    int32_t (*max_pipe_threads)(APerformanceHintManager *);
} H;
static pthread_mutex_t g_mu = PTHREAD_MUTEX_INITIALIZER;
static APerformanceHintSession *g_s; static int g_state;
static int64_t g_pref_rate;
static void avail_init(void) {
    g_state = -1;
    bool enabled = PERF_CFG_BOOL(dev.adpf_enabled, 1) != 0;
    void *h = enabled ? dlopen("libandroid.so", RTLD_NOW) : NULL;
    if (h) {
        H.get = dlsym(h, "APerformanceHint_getManager"); H.create = dlsym(h, "APerformanceHint_createSession"); H.target = dlsym(h, "APerformanceHint_updateTargetWorkDuration");
        H.report = dlsym(h, "APerformanceHint_reportActualWorkDuration"); H.threads = dlsym(h, "APerformanceHint_setThreads"); H.close = dlsym(h, "APerformanceHint_closeSession");
        H.pref_rate = dlsym(h, "APerformanceHint_getPreferredUpdateRateNanos");
        H.wd_create = dlsym(h, "AWorkDuration_create"); H.wd_release = dlsym(h, "AWorkDuration_release"); H.wd_start = dlsym(h, "AWorkDuration_setWorkPeriodStartTimestampNanos");
        H.wd_total = dlsym(h, "AWorkDuration_setActualTotalDurationNanos"); H.wd_cpu = dlsym(h, "AWorkDuration_setActualCpuDurationNanos");
        H.wd_gpu = dlsym(h, "AWorkDuration_setActualGpuDurationNanos"); H.report2 = dlsym(h, "APerformanceHint_reportActualWorkDuration2");
        H.cfg_create = dlsym(h, "ASessionCreationConfig_create"); H.cfg_release = dlsym(h, "ASessionCreationConfig_release"); H.cfg_tids = dlsym(h, "ASessionCreationConfig_setTids");
        H.cfg_target = dlsym(h, "ASessionCreationConfig_setTargetWorkDurationNanos"); H.cfg_pipeline = dlsym(h, "ASessionCreationConfig_setGraphicsPipeline");
        H.create_cfg = dlsym(h, "APerformanceHint_createSessionUsingConfig"); H.feature = dlsym(h, "APerformanceHint_isFeatureSupported");
        H.max_pipe_threads = dlsym(h, "APerformanceHint_getMaxGraphicsPipelineThreadsCount");
    }
    APerformanceHintManager *mgr = (H.get && H.create && H.target && H.report) ? H.get() : NULL;
    g_pref_rate = (mgr && H.pref_rate) ? H.pref_rate(mgr) : 0;
    PnAdpfCaps caps = {
        .enabled = enabled, .has_manager = mgr != NULL,
        .has_threads = H.threads != NULL, .has_close = H.close != NULL,
        .has_report2 = H.report2 != NULL && H.wd_create != NULL && H.wd_gpu != NULL,
        .has_create_cfg = H.cfg_create && H.cfg_tids && H.cfg_target && H.cfg_pipeline && H.create_cfg,
        .has_feature_fn = H.feature != NULL, .feat_sessions = H.feature ? H.feature(0) : false,
        .feat_graphics_pipeline = H.feature ? H.feature(3) : false,
        .pipeline_enabled = PERF_CFG_BOOL(dev.adpf_pipeline, 1) != 0, .preferred_rate_ns = g_pref_rate,
        .max_pipeline_threads = (mgr && H.max_pipe_threads) ? H.max_pipe_threads(mgr) : 0,
    };
    if (caps.enabled && mgr && H.feature) {
        bool flags[6]; char b[224];
        for (int i = 0; i < 6; i++) flags[i] = H.feature(i);
        pn_hal_adpf_format_features(b, sizeof b, flags, caps.has_report2, g_pref_rate, caps.max_pipeline_threads);
        VLOG("%s", b);
    }
    switch (pn_hal_adpf_init(&caps)) {
    case PnAdpfInitResult_Disabled:
        VLOG("DM_VK_ADPF=0: no performance hint session"); break;
    case PnAdpfInitResult_NoManager:
        VRED("no ADPF performance hint manager: the frame's threads run on the default governor"); break;
    case PnAdpfInitResult_Unsupported:
        VLOG("ADPF hint sessions not supported by platform Power HAL (preferred_rate=%lld): default governor", (long long)g_pref_rate); break;
    default: g_state = 1; break;
    }
}
static int avail(void) { static pthread_once_t once = PTHREAD_ONCE_INIT; pthread_once(&once, avail_init); return g_state > 0; }
static int try_create_cfg(APerformanceHintManager *mgr, const int32_t *tids, size_t nt, int64_t tgt, _Bool pipe, APerformanceHintSession **out) {
    void *c = H.cfg_create();
    if (!c) return ENOMEM;
    H.cfg_tids(c, tids, nt);
    H.cfg_target(c, tgt);
    H.cfg_pipeline(c, pipe);
    int r = H.create_cfg(mgr, c, out);
    if (H.cfg_release) H.cfg_release(c);
    return r;
}
static void session_update(void) {   // g_mu held
    for (int iter = 0; iter < 3; iter++) {
        uint64_t now = now_ns();
        PnAdpfAction act = pn_hal_adpf_plan_update(now);
        if (act.kind == PnAdpfActionKind_None)
            return;
        if (act.kind == PnAdpfActionKind_SetThreads) {
            bool ok = g_s && H.threads && !H.threads(g_s, act.tids, (size_t)act.nt);
            if (!pn_hal_adpf_on_set_threads(ok).retry_now) return;
            continue;
        }
        APerformanceHintManager *mgr = H.get();
        APerformanceHintSession *ns = NULL;
        int pipe = 0, cfg_rc = 0, err = 0;
        bool pipe_fail = false;
        if (act.use_pipeline) {
            cfg_rc = try_create_cfg(mgr, act.tids, (size_t)act.nt, act.target_ns, 1, &ns);
            if (cfg_rc || !ns) { pipe_fail = true; ns = NULL; } else pipe = 1;
        }
        errno = 0;
        if (!ns) {
            ns = H.create(mgr, act.tids, (size_t)act.nt, act.target_ns);
            err = errno;
        }
        if (!ns && H.cfg_create && H.cfg_tids && H.cfg_target && H.cfg_pipeline && H.create_cfg && !act.use_pipeline) {
            cfg_rc = try_create_cfg(mgr, act.tids, (size_t)act.nt, act.target_ns, 0, &ns);
            if (cfg_rc) ns = NULL;
        }
        if (ns) {
            if (g_s && H.close) H.close(g_s);
            g_s = ns;
        }
        PnAdpfOutcome out = pn_hal_adpf_on_create(ns != NULL, pipe != 0, pipe_fail, now);
        if (out.log_plain_fallback) VLOG("ADPF graphics pipeline session of %d threads not made (%d): a plain one", act.nt, cfg_rc);
        if (out.log_created)
            VLOG("ADPF session%s: %d threads, target %.2f ms%s", pipe ? " (graphics pipeline)" : "", out.nt, out.target_ns / 1e6, out.recovered_after ? " (recovered)" : "");
        if (out.log_red) {
            char soc[PROP_VALUE_MAX] = "", msg[448];
            if (__system_property_get("ro.soc.model", soc) <= 0 || !soc[0]) {
                if (__system_property_get("ro.board.platform", soc) <= 0) soc[0] = 0;
            }
            const char *es = err ? strerror(err) : NULL;
            pn_hal_adpf_format_fail_ex(msg, sizeof msg, android_get_device_api_level(), soc,
                act.tids, act.nt, act.target_ns, g_pref_rate, cfg_rc, err, es,
                out.fail_count, out.max_retries,
                H.threads != NULL, H.report2 != NULL, H.create_cfg != NULL, H.close != NULL);
            VRED("%s", msg);
        }
        if (!out.retry_now) return;
    }
}
void vka_perf_thread(int nice) {
    static __thread int in;
    if (in == 1) return;
    if (nice && !in) setpriority(PRIO_PROCESS, 0, nice);
    in = avail() ? 2 : 1;
    if (in == 1) return;
    pthread_mutex_lock(&g_mu);
    if (pn_hal_adpf_register_tid((int32_t)gettid())) in = 1;
    session_update();
    pthread_mutex_unlock(&g_mu);
}
// Per-frame ADPF duration/span reporting (DM_VK_ADPF_SPAN; policy in crates/rt-gpu-hal/src/adpf.rs, notes in peanuts-docs/reference/frame-rate.md).
int64_t vka_cap_period_clamp(int64_t ns);   // PEANUTS: the active frame cap's period as the shortest (vka_dev.c, the GPU floor's rule too)
static int adpf_gpu_ok(void) { return H.report2 && H.wd_create && H.wd_gpu && PERF_LIVE_BOOL(adpf_gpu, 1); }
static PnAdpfPlan adpf_plan_now(int64_t pres_ns, int with_gpu) { int vka_floor_adpf(void), vka_floor_kgsl(void); int64_t vka_floor_period_ns(void); return pn_hal_adpf_plan(vka_floor_period_ns(), pres_ns, vka_floor_adpf(), !V.perf_hint && !vka_floor_kgsl(), PERF_LIVE_I32(adpf_span_pct, -1), with_gpu != 0); }
uint64_t vka_floor_span_of(uint64_t f); uint64_t now_ns(void);
static void pace_tick(double period_s);
void vka_perf_frame(double period_s) {
    pace_tick(period_s);
    extern _Atomic int64_t vka_period_min_ns;
    int64_t m = atomic_load_explicit(&vka_period_min_ns, memory_order_relaxed);
    int64_t nm = pn_hal_adpf_period_min_step(period_s, m);
    if (nm != m) atomic_store_explicit(&vka_period_min_ns, nm, memory_order_relaxed);
    if (!avail()) return;
    vka_perf_thread(0);
    static __thread int64_t last; struct timespec ts; clock_gettime(CLOCK_THREAD_CPUTIME_ID, &ts);
    int64_t c = (int64_t)ts.tv_sec * 1000000000ll + ts.tv_nsec, work = last ? c - last : 0; last = c;
    static __thread int64_t wlast; clock_gettime(CLOCK_MONOTONIC, &ts); int64_t w = (int64_t)ts.tv_sec * 1000000000ll + ts.tv_nsec, w0 = wlast; wlast = w;
    int64_t gpu = 0, s_start = 0, s_total = 0;
    int with_gpu = adpf_gpu_ok();
    int64_t pres_ns = vka_cap_period_clamp(period_s > 0.004 && period_s < 0.2 ? (int64_t)(period_s * 1e9) : 16666667);
    int vka_floor_adpf(void), vka_floor_kgsl(void); int64_t vka_floor_period_ns(void);
    int64_t shortest_ns = vka_floor_period_ns();
    int floor_adpf = vka_floor_adpf();
    bool adpf_transport = !V.perf_hint && !vka_floor_kgsl();
    int32_t span_pct = PERF_LIVE_I32(adpf_span_pct, -1);
    PnAdpfPlan plan = pn_hal_adpf_plan(shortest_ns, pres_ns, floor_adpf, adpf_transport, span_pct, with_gpu != 0);
    if (with_gpu || work > 0) {
        static __thread uint64_t reported; uint64_t f = vka_frame();
        for (uint64_t k = 2; k < 14 && k < f; k++) {
            uint64_t g = f - k; double gm = gpb_gpu_ms(g); if (!(gm > 0)) continue;
            if (!plan.span_pct) { gpu = (int64_t)(gm * 1e6); break; }
            if (g <= reported) break;
            uint64_t sp = vka_floor_span_of(g), st = pn_vkb_frame_began(g), now = now_ns();
            if (!sp || !st || st > now || now - st > 2000000000ull) continue;
            gpu = (int64_t)(gm * 1e6); s_total = (int64_t)sp; s_start = w - (int64_t)(now - st); reported = g;
            break;
        }
    }
    pthread_mutex_lock(&g_mu);
    pn_hal_adpf_note_frame_started();
    session_update();
    PnAdpfFrameDecision dec = pn_hal_adpf_frame_decide(shortest_ns, pres_ns, floor_adpf, adpf_transport, span_pct, with_gpu != 0, work, w0 ? w - w0 : 0, gpu, s_start, s_total);
    if (dec.update_target && g_s) { H.target(g_s, dec.target_ns); VLOG("ADPF target %.2f ms", dec.target_ns / 1e6); }
    if (dec.report_kind == PnAdpfReportKind_SpanReport2 || dec.report_kind == PnAdpfReportKind_GpuReport2) {
        static void *wd; if (!wd) wd = H.wd_create();
        if (wd) {
            bool is_span = dec.report_kind == PnAdpfReportKind_SpanReport2;
            H.wd_start(wd, is_span ? s_start : w0); H.wd_total(wd, is_span ? s_total : w - w0); H.wd_cpu(wd, work > 0 ? work : 0); H.wd_gpu(wd, gpu);
            int r = g_s ? H.report2(g_s, wd) : 0; static int nl;
            if (r && nl++ < 3) VRED("ADPF report %s: %d", is_span ? "of the frame's span" : "with GPU time", r);
            else if (!r && !nl++) VLOG("ADPF: frames report their %s (%.2f ms, GPU %.2f ms) against %.2f ms", is_span ? "span" : "GPU time", (is_span ? s_total : w - w0) / 1e6, gpu / 1e6, dec.target_ns / 1e6);
        }
    } else if (dec.report_kind == PnAdpfReportKind_LegacyReport && g_s) H.report(g_s, dec.report_ns);
    pthread_mutex_unlock(&g_mu);
}
// ---------- The pace line (crates/rt-scheduler/src/pace.rs) ----------
// DM_VK_PACE_LOG=<ms> (live; default 5000, 0 off): interval shares, GPU/span p50/p90, replay cost, floor, ADPF, thermal, clocks.
void vka_worker_waits(uint64_t *room_ns, uint64_t *sub_ns); uint64_t vka_worker_sub_cpu(void); void gpb_stats(uint64_t *passes, uint64_t *draws);
const char *vka_floor_state(int *pct, int *res); void vka_present_rates(int *fps, double *hz);
static void *th_mgr; static int (*th_st)(void *); static float (*th_hr)(void *, int);   // the thermal manager, looked up once (th_status)
static void th_look(void) { void *h = dlopen("libandroid.so", RTLD_NOW); void *(*acq)(void) = h ? (void *(*)(void))dlsym(h, "AThermal_acquireManager") : NULL;
    if (acq) { th_mgr = acq(); th_st = (int (*)(void *))dlsym(h, "AThermal_getCurrentThermalStatus"); th_hr = (float (*)(void *, int))dlsym(h, "AThermal_getThermalHeadroom"); } }
static int th_status(void) { static pthread_once_t once = PTHREAD_ONCE_INIT; pthread_once(&once, th_look); return th_mgr && th_st ? th_st(th_mgr) : -1; }   // once, from any thread
static int pace_thermal(float *headroom) {   // the thermal status (-1: not available) and the headroom (NaN when the platform has none)
    int s = th_status();
    *headroom = th_mgr && th_hr ? th_hr(th_mgr, 0) : __builtin_nanf("");
    pn_hal_live_heat(s, *headroom);
    return s;
}
// Thermal state on iOS scale (0 nominal..3 critical), opt-in via DM_THERMAL_CAP=1, cached 1 s (pn_hal_thermal_scale).
int dm_thermal_now(void) {
    static _Atomic int on = -1, cached = -1; static _Atomic uint64_t at;
    int o = atomic_load_explicit(&on, memory_order_relaxed);
    if (o < 0) { o = vka_rt_thermal_cap() ? 1 : 0; atomic_store_explicit(&on, o, memory_order_relaxed); }
    if (!o) return -1;
    struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts); uint64_t t = (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec + 1, a = atomic_load_explicit(&at, memory_order_relaxed);
    if (!a || t - a >= 1000000000ull) {   // two threads may both read it at the turn of a second: harmless
        int s = th_status();
        atomic_store_explicit(&cached, (int)pn_hal_thermal_scale(s), memory_order_relaxed); atomic_store_explicit(&at, t, memory_order_relaxed);
    }
    return atomic_load_explicit(&cached, memory_order_relaxed);
}
// "now/cap" MHz of the GPU (KGSL: gpuclk and max_gpuclk in Hz, the cap lowered by thermal limits; else devfreq's cur_freq / max_freq), "not readable" where neither is.
// With the CPU's it tells a frame held by a clock cap (Forgejo #224, #248, #264: CPU caps of 1.7-2.0 GHz on a Galaxy S25 with Qualcomm's driver while the GPU clock floor
// asked for its highest clock) from one that is not
// Second pace line: per-frame recording breakdown and replay/encoder thread scheduling.
void vka_draw_pace(char *b, size_t n, double *all_ms); void vka_enc_pace(char *b, size_t n, double frames); void vka_exec_phases(uint64_t *begin, uint64_t *prep, uint64_t *commit); void vka_exec_commit_parts(uint64_t *enc, uint64_t *up, uint64_t *sub); void vka_exec_begin_parts(uint64_t *slot, uint64_t *join); void vka_mem_join_stats(uint64_t *idle_ns); void vka_submit_stats(uint64_t *lock_ns, uint64_t *call_ns, uint64_t *n); void vka_qhold_stats(uint64_t *v);
int vka_rec_tid(void); int vka_enc_tid(void);
static int pace_thr(int tid, PnPaceThr *o) {
    if (tid <= 0) return 0;
    char p[64], b[2048]; FILE *f; int ok = 0;
    snprintf(p, sizeof p, "/proc/self/task/%d/schedstat", tid);
    if ((f = fopen(p, "re"))) { size_t k = fread(b, 1, sizeof b - 1, f); b[k] = 0; fclose(f); ok = pn_sched_pace_schedstat(b, o); }
    snprintf(p, sizeof p, "/proc/self/task/%d/status", tid);
    if (ok && (f = fopen(p, "re"))) { size_t k = fread(b, 1, sizeof b - 1, f); b[k] = 0; fclose(f); if (!pn_sched_pace_status(b, o)) o->vol = o->invol = 0; }
    return ok;
}
static void pace_cost(uint64_t f, double nf, double rec_ms) {
    static int rtid, etid; static PnPaceThr r0, e0; static uint64_t b0, p0, c0, ce0, cu0, cs0, ql0, qc0, qn0, qh0[4], sl0, jn0, ji0;
    uint64_t bg, pr, cm, ce, cu, cs, ql, qc, qn, qh[4], sl, jn, ji; vka_qhold_stats(qh); vka_exec_phases(&bg, &pr, &cm); vka_exec_commit_parts(&ce, &cu, &cs); vka_submit_stats(&ql, &qc, &qn);
    vka_exec_begin_parts(&sl, &jn); vka_mem_join_stats(&ji);
    int rt = vka_rec_tid(), et = vka_enc_tid(); PnPaceThr r1 = {0}, e1 = {0};
    int rok = pace_thr(rt, &r1), eok = pace_thr(et, &e1);
    int rfirst = rt != rtid, efirst = et != etid;   // (a new thread: its counters from the next window)
    PnPaceThr rd = pn_sched_pace_thr_delta(&r0, &r1), ed = pn_sched_pace_thr_delta(&e0, &e1);
    char dp[700], ep[400]; double all_ms = 0; vka_draw_pace(dp, sizeof dp, &all_ms); vka_enc_pace(ep, sizeof ep, nf);
    double dms = nf ? all_ms / nf : 0, pms = nf ? (pr - p0) / 1e6 / nf : 0, bms = nf ? (bg - b0) / 1e6 / nf - pms : 0, cms = nf ? (cm - c0) / 1e6 / nf : 0;
    double sms = nf ? (sl - sl0) / 1e6 / nf : 0, jms = nf ? (jn - jn0) / 1e6 / nf : 0, ims = nf ? (ji - ji0) / 1e6 / nf : 0;
    char rs[160], es[160];
    if (rok && !rfirst && nf) snprintf(rs, sizeof rs, "on a core %.1f ms, waited for a core %.1f ms, %.0f blocked / %.0f preempted switches", rd.run_ns / 1e6 / nf, rd.wait_ns / 1e6 / nf, rd.vol / nf, rd.invol / nf);
    else snprintf(rs, sizeof rs, "%s", rok ? "from the next line" : "not readable");
    if (eok && !efirst && nf) snprintf(es, sizeof es, "on a core %.1f ms, waited for a core %.1f ms, %.0f blocked / %.0f preempted switches", ed.run_ns / 1e6 / nf, ed.wait_ns / 1e6 / nf, ed.vol / nf, ed.invol / nf);
    else snprintf(es, sizeof es, "%s", eok ? "from the next line" : et ? "not readable" : "off");
    if (nf) VLOG("pace cost up to frame %llu, a frame: recording %.1f ms = draws %.1f + texture prepare %.1f + submission start %.1f (waiting for a command buffer slot's GPU work %.1f, segment joins %.1f (queue idle %.1f), the rest %.1f) + commit %.1f (encoder drain %.1f, uploads %.1f, queue submit %.1f) + other records %.1f; all queue submits %.1f a frame: their lock %.1f ms, the driver %.1f ms; the lock held by the present %.1f ms (its submit %.1f, vkQueuePresentKHR %.1f; on its own queue, without the lock, %.1f) and the GPU clock floor %.1f; replay thread %s; encoder %s; "
                 "encoder calls ms (count): %s; %s", (unsigned long long)f, rec_ms, dms, pms, bms, sms, jms, ims, bms - sms - jms, cms, (ce - ce0) / 1e6 / nf, (cu - cu0) / 1e6 / nf, (cs - cs0) / 1e6 / nf,
                 rec_ms - dms - pms - bms - cms, (qn - qn0) / nf, (ql - ql0) / 1e6 / nf, (qc - qc0) / 1e6 / nf,
                 (qh[0] - qh0[0] + qh[1] - qh0[1]) / 1e6 / nf, (qh[0] - qh0[0]) / 1e6 / nf, (qh[1] - qh0[1]) / 1e6 / nf, (qh[3] - qh0[3]) / 1e6 / nf, (qh[2] - qh0[2]) / 1e6 / nf, rs, es, ep[0] ? ep : "none", dp[0] ? dp : "no draws timed");
    pn_vkb_work_log(f, nf, rec_ms - dms - pms - bms - cms);
    rtid = rt; etid = et; if (rok) r0 = r1; if (eok) e0 = e1; b0 = bg; p0 = pr; c0 = cm; sl0 = sl; jn0 = jn; ji0 = ji; ce0 = ce; cu0 = cu; cs0 = cs; ql0 = ql; qc0 = qc; qn0 = qn; for (int i = 0; i < 4; i++) qh0[i] = qh[i];
}
static void pace_tick(double period_s) {
    static float head = __builtin_nanf("");   // read at the tick alone: a second read soon after one gives NaN
    if (pn_hal_live_due()) vka_hal_live_adapt_tick(pace_thermal(&head), 0u, 0u);   // the adaptive HAL's own tick, every 5 s whether or not the pace log is on
    static PnPace P; static uint64_t sampled;
    int ms = PERF_LIVE_I32(pace_log_ms, 5000); if (ms <= 0) return;
    uint64_t now = now_ns(), f = vka_frame(), draws = 0, rec = 0, cpu = vka_worker_sub_cpu(); gpb_stats(NULL, &draws); vka_worker_waits(NULL, &rec);
    if (!P.t0) pace_cost(f, 0, 0);   // logs nothing: the counters' first window starts here
    if (!P.t0) { char e0[8]; uint64_t n0; vka_rp_end_stats(e0, sizeof e0, &n0); pn_sched_pace_reset(&P, now, f, draws, rec, cpu); sampled = f > 10 ? f - 10 : 0; return; }   // (the pass-end totals start with the first window)   // (sampled <= f - 10 from here on: the catch-up below cannot wrap)
    pn_sched_pace_frame(&P, period_s);
    if (f > 10 + 64 && f - 10 - sampled > 64) sampled = f - 10 - 64;   // (the rings keep 64 frames)
    for (uint64_t g = sampled + 1; f > 10 && g <= f - 10; g++) { double sp = vka_floor_span_of(g) / 1e6; pn_sched_pace_gpu_sample(&P, gpb_gpu_ms(g), sp); }   // GPU times come in a few frames late
    if (f > 10 && f - 10 > sampled) sampled = f - 10;
    if (now - P.t0 < (uint64_t)ms * 1000000ull) return;
    double s = (now - P.t0) / 1e9, nf = f > P.f0 ? (double)(f - P.f0) : 0;
    char itv[96], cpus[160], gpus[48]; pn_sched_pace_intervals(&P, itv, sizeof itv); pn_hal_pace_cpu(cpus, sizeof cpus); pn_hal_pace_gpu(gpus, sizeof gpus);
    int fl = -1, flr = 0; const char *fk = vka_floor_state(&fl, &flr); int wfps = 0; double hz = 0; vka_present_rates(&wfps, &hz);
    int th = th_status();
    int pct = adpf_plan_now(0, adpf_gpu_ok()).span_pct;
    bool have = false; int64_t tg = 0; pn_hal_adpf_status(&have, &tg);
    char adpf[64]; if (!have) snprintf(adpf, sizeof adpf, "no session"); else if (pct) snprintf(adpf, sizeof adpf, "span against %.1f ms", tg / 1e6); else snprintf(adpf, sizeof adpf, "present period against %.1f ms", tg / 1e6);
    char flb[48]; if (fl < 0) snprintf(flb, sizeof flb, "%s", fk); else snprintf(flb, sizeof flb, "%s %d %% (%d)", fk, fl, flr);
    VLOG("pace up to frame %llu (%.1f s): interval %s; %.1f fps; GPU busy p50/p90 %.1f/%.1f ms, recording start to GPU end p50/p90 %.1f/%.1f ms; replay recording %.1f ms a frame (its CPU %.1f), %.0f draws; "
         "GPU clock floor %s; ADPF %s; window %d fps, panel %.2f Hz; thermal %d, headroom %.2f; CPU MHz %s; GPU MHz %s",
         (unsigned long long)f, s, itv, nf / s, pn_sched_pace_pct(P.gpu_us, P.ng, 50), pn_sched_pace_pct(P.gpu_us, P.ng, 90), pn_sched_pace_pct(P.span_us, P.ns, 50), pn_sched_pace_pct(P.span_us, P.ns, 90),
         nf ? (rec - P.rec0) / 1e6 / nf : 0.0, nf ? (cpu - P.cpu0) / 1e6 / nf : 0.0, nf ? (draws - P.draws0) / nf : 0.0, flb, adpf, wfps, hz, th, (double)head, cpus, gpus);
    pn_hal_live_load(s, nf / s, vka_cap_period_clamp((int64_t)(period_s * 1e9)), pn_sched_pace_pct(P.gpu_us, P.ng, 50), nf ? (rec - P.rec0) / 1e6 / nf : 0.0);   // what the resolution scale Auto goes by
    if (vka_shadow_on()) {
        static uint64_t sh_sync0, sh_skip0, sh_pg0;
        uint64_t slabs = 0, syncs = 0, fast_skips = 0, pages_copied = 0, hot_chunks = 0, ns = 0;
        vka_shadow_stats(&slabs, &syncs, &fast_skips, &pages_copied, &hot_chunks, &ns);
        uint64_t dsyncs = syncs - sh_sync0, dskips = fast_skips - sh_skip0, dpages = pages_copied - sh_pg0;
        static uint64_t sh_b0, sh_ns0; static int sh_seen; uint64_t b = pages_copied << 12;
        if (!sh_seen) { sh_seen = 1; sh_sync0 = syncs; sh_skip0 = fast_skips; sh_pg0 = pages_copied; sh_b0 = b; sh_ns0 = ns; dsyncs = dskips = dpages = 0; }   // the first window counts from here, not from the start of the process
        if (dsyncs > 0 || slabs > 0) {
            VLOG("shadow pool (%.1f s): slabs=%llu syncs=%llu fast_skips=%llu (%.1f slabs a sync) pages_copied=%llu hot_chunks=%llu; a frame: copied %.2f MB, sync %.2f ms",
                 s, (unsigned long long)slabs, (unsigned long long)dsyncs, (unsigned long long)dskips,
                 dsyncs ? (double)dskips / (double)dsyncs : 0.0,   // clean slabs passed over in O(1): a count per sync, not a share
                 (unsigned long long)dpages, (unsigned long long)hot_chunks,
                 nf ? (double)(b - sh_b0) / 1e6 / nf : 0.0, nf ? (double)(ns - sh_ns0) / 1e6 / nf : 0.0);
        }
        sh_sync0 = syncs; sh_skip0 = fast_skips; sh_pg0 = pages_copied; sh_b0 = b; sh_ns0 = ns;
    }
    { char eb[1024]; uint64_t ends = 0; vka_rp_end_stats(eb, sizeof eb, &ends);   // the window's pass ends by cause (render-graph spec "Pass end causes")
      VLOG("pass ends up to frame %llu (%.0f frames, %llu ends): %s", (unsigned long long)f, nf, (unsigned long long)ends, eb); }
    pace_cost(f, nf, nf ? (rec - P.rec0) / 1e6 / nf : 0.0);
    pn_sched_pace_reset(&P, now, f, draws, rec, cpu);
}
// rt-nvn host/rate.rs's time-constraint request for its acquire / present thread (Apple's THREAD_TIME_CONSTRAINT_POLICY): that thread joins the session, at display priority
void dm_perf_time_constraint(uint64_t period_ns) {
    vka_perf_thread(-8);
    if (!avail()) return;
    pthread_mutex_lock(&g_mu);
    int64_t c_ns = vka_cap_period_clamp((int64_t)period_ns);   // the frame cap's period for the GPU floor and ADPF (0.1.8)
    PnAdpfPlan p = adpf_plan_now(c_ns, adpf_gpu_ok());
    if (!p.span_pct && period_ns >= 4000000 && period_ns <= 200000000 && pn_hal_adpf_set_target(p.target_ns) && g_s) H.target(g_s, p.target_ns);
    pthread_mutex_unlock(&g_mu);
}
// ---------- The [longframe] line's attribution on the Vulkan replay (hooks of rt-nvn's frame_stats.rs) ----------
// gpb_frame_extra reports replay/encoder/pool/pipeline waits per frame; gpb_gpu_extra reports GPU span and top 3 busiest threads.
void vka_worker_waits(uint64_t *room_ns, uint64_t *sub_ns); uint64_t vka_enc_waits(void); uint64_t vka_worker_sub_cpu(void);
void vka_mem_waits(uint64_t *place_ns, uint64_t *place_bytes, uint64_t *place_n, uint64_t *give_ns, uint64_t *wait_rec_ns, uint64_t *wait_other_ns);
void vka_mem_pend_waits(uint64_t *ns, uint64_t *n);   // vka_mem.c: the waits for give-backs (pend_wait), for "waited for give-backs" below
void vka_tex_new_stats(uint64_t *n, uint64_t *ns);   // vka_tex.c: new images and the time they took on the replay thread (with their first content), for "new images" below
void vka_pso_frame_waits(uint64_t *kept_ns, uint64_t *skips, uint64_t *fill_ns);   // vka_pso.c: "kept-result pipelines", "skipped draws", "pipeline states" below
// Sampler thread (dm-lfthreads): reads /proc/self/task/<tid>/{schedstat,stat} every DM_LONGFRAME_THREADS ms (250, 0 off).
enum { TS_MAX = 192, TS_RING = 16, TS_REQ = 16 };
typedef struct { uint64_t t; int n; PnHalThreadSample e[TS_MAX]; } tsnap;
static tsnap g_ts[TS_RING]; static unsigned g_tsn;
static struct { uint64_t f, since; int state; char s[220]; } g_tsq[TS_REQ];   // state 1 = asked, 2 = answered (under g_tsmu)
static pthread_mutex_t g_tsmu = PTHREAD_MUTEX_INITIALIZER; static pthread_cond_t g_tscv = PTHREAD_COND_INITIALIZER;
static uint64_t ts_now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec; }
static int ts_read(tsnap *s) {
    DIR *d = opendir("/proc/self/task"); if (!d) return 0;
    static long hz; if (!hz) { hz = sysconf(_SC_CLK_TCK); if (hz <= 0) hz = 100; }
    struct dirent *de; s->n = 0; s->t = ts_now(); char path[64], b[512];
    while ((de = readdir(d)) && s->n < TS_MAX) {
        int tid = atoi(de->d_name); if (tid <= 0) continue;
        uint64_t ns = 0; int ok = 0;
        snprintf(path, sizeof path, "/proc/self/task/%d/schedstat", tid);
        FILE *f = fopen(path, "re");
        if (f) { unsigned long long r; ok = fscanf(f, "%llu", &r) == 1; fclose(f); ns = ok ? r : 0; }
        if (!ok) {
            snprintf(path, sizeof path, "/proc/self/task/%d/stat", tid);
            if ((f = fopen(path, "re"))) {
                size_t k = fread(b, 1, sizeof b - 1, f); fclose(f); b[k] = 0;
                char *q = strrchr(b, ')'); unsigned long long ut, st;
                if (q && sscanf(q + 2, "%*c %*d %*d %*d %*d %*d %*u %*u %*u %*u %*u %llu %llu", &ut, &st) == 2) { ns = (ut + st) * (1000000000ull / (uint64_t)hz); ok = 1; }
            }
        }
        if (ok) { s->e[s->n].tid = tid; s->e[s->n].ns = ns; s->n++; }
    }
    closedir(d);
    return s->n;
}
static int ts_period_ms(void) { static int v = -1; if (v < 0) { v = (int)PERF_CFG_U32(dev.longframe_threads_ms, 250u); if (v < 0) v = 0; } return v; }
static void ts_busiest(const tsnap *base, const tsnap *now, char *out, size_t n) {   // "busiest threads over <ms>: '<name>' <ms>, …" between two readings
    int32_t tids[3]; uint64_t ds[3];
    size_t m = pn_hal_top3_busiest(base->e, (size_t)base->n, now->e, (size_t)now->n, tids, ds);
    size_t o = (size_t)snprintf(out, n, "busiest threads over %.0f ms:", (now->t - base->t) / 1e6);
    for (size_t k = 0; k < m && o < n; k++) {
        char path[64], nm[32] = "?"; snprintf(path, sizeof path, "/proc/self/task/%d/comm", tids[k]);
        FILE *f = fopen(path, "re"); if (f) { if (fgets(nm, sizeof nm, f)) nm[strcspn(nm, "\n")] = 0; fclose(f); }
        o += (size_t)snprintf(out + o, n - o, "%s '%s' %.0f", k ? "," : "", nm, ds[k] / 1e6);
    }
}
static void *ts_main(void *a) {
    (void)a; pthread_setname_np(pthread_self(), "dm-lfthreads");
    tsnap *tmp = malloc(sizeof *tmp), *base = malloc(sizeof *base); if (!tmp || !base) return NULL;
    uint64_t next = 0;
    pthread_mutex_lock(&g_tsmu);
    for (;;) {
        int q = -1; for (int i = 0; i < TS_REQ; i++) if (g_tsq[i].state == 1) { q = i; break; }
        uint64_t now = ts_now();
        if (q < 0 && now < next) {   // nothing asked and not yet time for a reading: wait for either
            uint64_t dl = next - now; struct timespec ts; clock_gettime(CLOCK_REALTIME, &ts);
            ts.tv_sec += (time_t)(dl / 1000000000ull); ts.tv_nsec += (long)(dl % 1000000000ull); if (ts.tv_nsec >= 1000000000l) { ts.tv_sec++; ts.tv_nsec -= 1000000000l; }
            pthread_cond_timedwait(&g_tscv, &g_tsmu, &ts); continue;
        }
        uint64_t since = q >= 0 ? g_tsq[q].since : 0, fq = q >= 0 ? g_tsq[q].f : 0;
        pthread_mutex_unlock(&g_tsmu);
        int ok = ts_read(tmp);
        pthread_mutex_lock(&g_tsmu);
        if (q >= 0) {
            int got = 0;
            for (unsigned k = 0; k < TS_RING && k < g_tsn; k++) { const tsnap *s = &g_ts[(g_tsn - 1 - k) % TS_RING]; if (s->t <= since) { *base = *s; got = 1; break; } }
            g_tsq[q].s[0] = 0;
            char b[220] = "";
            if (got && ok) { pthread_mutex_unlock(&g_tsmu); ts_busiest(base, tmp, b, sizeof b); pthread_mutex_lock(&g_tsmu); }
            if (g_tsq[q].f == fq && g_tsq[q].state == 1) { memcpy(g_tsq[q].s, b, sizeof b); g_tsq[q].state = 2; }   // (else a newer frame took the slot meanwhile: asked again)
        }
        if (ok) { g_ts[g_tsn++ % TS_RING] = *tmp; next = ts_now() + (uint64_t)ts_period_ms() * 1000000ull; }
    }
    return NULL;
}
void gpb_frame_extra(uint64_t f, char *out, size_t n) {
    static uint64_t proom, psub, penc, psave, ppw, ppl, pplb, ppln, pgv, pwr, pwo, pt, psc, pnn, pnns; static int init;
    static uint64_t pkept, pskip, pfill; uint64_t kept = 0, skip = 0, fill = 0; vka_pso_frame_waits(&kept, &skip, &fill);
    static uint64_t ppwn, ppwns; uint64_t pwns = 0, pwn = 0; vka_mem_pend_waits(&pwns, &pwn);
    uint64_t nn = 0, nns = 0; vka_tex_new_stats(&nn, &nns);
    uint64_t room = 0, sub = 0, enc = vka_enc_waits(), save = 0, pw = 0, pl = 0, plb = 0, pln = 0, gv = 0, wr = 0, wo = 0, t = ts_now(), sc = vka_worker_sub_cpu(); vka_worker_waits(&room, &sub); vka_pso_waits(&save, &pw);
    vka_mem_waits(&pl, &plb, &pln, &gv, &wr, &wo);
    static int ts_on = -1; if (ts_on < 0) { ts_on = ts_period_ms() > 0; if (ts_on) { pthread_t th; if (pthread_create(&th, NULL, ts_main, NULL)) ts_on = 0; else pthread_detach(th); } }
    if (init && n) {
        snprintf(out, n, "game waited for the replay worker %.1f, replay recording %.1f (its CPU %.1f), replay waited for the encoder %.1f, cache save %.1f, waited for prewarm %.1f; "
                         "pool placement %.1f ms (%llu pools, %.1f MB), give-back %.1f ms, the pool table's lock waited for: replay %.1f, others %.1f; new images %llu, %.1f ms with their first content",
                 (room - proom) / 1e6, (sub - psub) / 1e6, (sc - psc) / 1e6, (enc - penc) / 1e6, (save - psave) / 1e6, (pw - ppw) / 1e6,
                 (pl - ppl) / 1e6, (unsigned long long)(pln - ppln), (plb - pplb) / 1048576.0, (gv - pgv) / 1e6, (wr - pwr) / 1e6, (wo - pwo) / 1e6,
                 (unsigned long long)(nn - pnn), (nns - pnns) / 1e6);
        size_t o = strlen(out);   // the pipelines' share the replay recording holds: kept-result draws' pipelines waited for, pipeline states filled, draws skipped
        if (o < n) snprintf(out + o, n - o, "; kept-result pipelines waited for %.1f ms, pipeline states filled %.1f ms, skipped draws %llu",
                            (kept - pkept) / 1e6, (fill - pfill) / 1e6, (unsigned long long)(skip - pskip));
        o = strlen(out);
        if (pwn != ppwn && o < n) snprintf(out + o, n - o, "; waited for give-backs %.1f ms (%llu)", (pwns - ppwns) / 1e6, (unsigned long long)(pwn - ppwn));
        if (ts_on && t - pt >= 100000000ull) {   // a long frame: the sampler names its busiest threads (read back at print time, gpb_gpu_extra)
            pthread_mutex_lock(&g_tsmu);
            int q = (int)(f % TS_REQ); g_tsq[q].f = f; g_tsq[q].since = pt; g_tsq[q].state = 1; g_tsq[q].s[0] = 0;
            pthread_cond_signal(&g_tscv);
            pthread_mutex_unlock(&g_tsmu);
        }
    } else if (n) out[0] = 0;
    proom = room; psub = sub; penc = enc; psave = save; ppw = pw; ppl = pl; pplb = plb; ppln = pln; pgv = gv; pwr = wr; pwo = wo; pt = t; psc = sc; pnn = nn; pnns = nns; init = 1;
    pkept = kept;
    pskip = skip;
    pfill = fill;
    ppwn = pwn;
    ppwns = pwns;
}
void gpb_gpu_extra(uint64_t f, char *out, size_t n) {
    double s = pn_vkb_frame_gpu_span_ms(f), b = gpb_gpu_ms(f);
    if (!n) return;
    size_t o = 0; out[0] = 0;
    if (s >= 0 && b >= 0) o = (size_t)snprintf(out, n, " (busy; span %.1f ms, %.1f waiting for the recording)", s, s > b ? s - b : 0.0);
    pthread_mutex_lock(&g_tsmu);
    int q = (int)(f % TS_REQ);
    if (g_tsq[q].f == f && g_tsq[q].state == 2 && g_tsq[q].s[0] && o < n) snprintf(out + o, n - o, "; %s", g_tsq[q].s);
    else if (g_tsq[q].f == f && g_tsq[q].state == 1 && o < n) snprintf(out + o, n - o, "; busiest threads: not read yet");
    pthread_mutex_unlock(&g_tsmu);
}
