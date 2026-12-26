// SPDX-License-Identifier: GPL-3.0-only
// What engine/host/hle_fpslock.c wrote into an engine's own frame rate limit before crates/rt-horizon/src/fps_lock.rs, for compare_fps_lock.c: the rules copied as they stood; old_value is the
// deciding part of dm_fps_lock_tick's writes, without the reads, the stores, a floor's maximum and the log.
#include <stdint.h>
#include <string.h>
#include "pn_horizon.h"

enum { FPS_F32 = PnFpsKind_FpsF32, VSYNCS_I32 = PnFpsKind_VsyncsI32, MS_F32 = PnFpsKind_MsF32, FPS_I32 = PnFpsKind_FpsI32, TICKS_U32 = PnFpsKind_TicksU32,
       SECS_F32 = PnFpsKind_SecsF32, MODE_U32 = PnFpsKind_ModeU32, FPS_F64 = PnFpsKind_FpsF64, MIN_VSYNCS_I32 = PnFpsKind_MinVsyncsI32, STEPS_I32 = PnFpsKind_StepsI32,
       EXTRA_VSYNCS_U8 = PnFpsKind_ExtraVsyncsU8, INTERVAL_I32 = PnFpsKind_IntervalI32, INTERVAL_MODE_U32 = PnFpsKind_IntervalModeU32 };
#define MS_MARGIN 0.5f
static float ms_want(int fps) { return 1000.0f / (float)fps - (fps == 60 ? MS_MARGIN : 0); }
static int vsync_kind(int kind) { return kind == VSYNCS_I32 || kind == MIN_VSYNCS_I32 || kind == STEPS_I32 || kind == EXTRA_VSYNCS_U8 || kind == INTERVAL_I32 || kind == INTERVAL_MODE_U32; }
static int follows_game(int kind) { return kind == MIN_VSYNCS_I32 || kind == STEPS_I32 || kind == EXTRA_VSYNCS_U8; }
static int rate_ok(int kind, int target) { return !(vsync_kind(kind) || kind == TICKS_U32) || 60 % target == 0; }
static int target_ok(int t) { return t == 0 || t == 15 || t == 20 || t == 30 || t == 40 || t == 45 || t == 60; }
static int row_holds(int kind, int t, int mx) {
    if (!rate_ok(kind, t)) return 0;
    return !mx || 60 / t <= mx;
}
static const int k_rates[] = {15, 20, 30, 40, 45, 60};

static int old_value(int kind, uint32_t scale, int target, uint64_t now, uint64_t *value) {
    if (!rate_ok(kind, target) || kind == STEPS_I32) return 0;
    if (kind == FPS_F64) {
        double cur, want = target; memcpy(&cur, &now, sizeof cur);
        if (cur == want || !(cur >= 10 && cur <= 120)) return 0;   // already set, or not set yet
        memcpy(value, &want, sizeof want); return 1;
    }
    if (kind == EXTRA_VSYNCS_U8) {
        uint16_t cur = (uint16_t)now, want = target == 60 ? 0x0000 : target == 30 ? 0x0101 : 0xffff;
        if (want == 0xffff || cur == want) return 0;
        *value = want; return 1;
    }
    uint32_t cur = (uint32_t)now, want;
    if (kind == FPS_F32 || kind == MS_F32) {
        int ms = kind == MS_F32; float f, w = ms ? ms_want(target) : (float)target; memcpy(&f, &cur, sizeof f); memcpy(&want, &w, sizeof want);
        if (cur == want || !(ms ? f >= 8 && f <= 100 : f >= 10 && f <= 120)) return 0;
    } else if (kind == SECS_F32) {
        float f, w = 1.0f / (float)target; memcpy(&f, &cur, sizeof f); memcpy(&want, &w, sizeof want);
        if (cur == want || !(f >= 1.0f / 120 && f <= 0.1f)) return 0;
    } else if (kind == TICKS_U32) {
        want = scale / (uint32_t)target;
        if (cur == want || cur < scale / 120 || cur > scale / 10) return 0;
    } else if (kind == INTERVAL_I32 || kind == INTERVAL_MODE_U32) {
        int mode = kind == INTERVAL_MODE_U32;
        want = 60 / (uint32_t)target - (uint32_t)mode;
        if (cur == want || cur < 1u - (uint32_t)mode || cur > 2u - (uint32_t)mode) return 0;
    } else if (kind == MODE_U32) {
        want = 1;
        if (cur) return 0;
    } else {
        int fps = kind == FPS_I32;
        want = fps ? (uint32_t)target : 60 / (uint32_t)target;
        if (cur == want || cur < (fps ? 10u : 1u) || cur > (fps ? 120u : 4u)) return 0;
    }
    *value = want; return 1;
}
