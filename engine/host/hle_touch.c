// Touchscreen: the front end pushes the whole set of touch points (dm_touch_set, front.h), and the game reads them every frame through nn::hid::GetTouchScreenState(s) (hle_hid.c → touch_fill_n).
// What a read gives, the reads before it and the gestures made from the touches are Rust's (pn_hz_touch_*, crates/rt-horizon/src/touch.rs); here are the front ends' entry points and the log.
// How the game reads (main 0x1b65260): it clears 16 states, asks for 16, and looks only at state 0 -- the touch count and each touch point's finger_id / x / y; the panel coordinate system is 1280x720
// (it writes the constant 0x2d0_00000500 = 720 << 32 | 1280 in the same function).
#include "dm.h"
#include "../include/pn_horizon.h"
#include "../include/pn_rt_env.h"
#include "front.h"
#include <stdatomic.h>
#include <stddef.h>
_Static_assert(sizeof(dm_touch) == sizeof(PnTouch) && offsetof(dm_touch, x) == offsetof(PnTouch, x) && offsetof(dm_touch, y) == offsetof(PnTouch, y), "a touch, as touch.rs reads it");
_Static_assert(sizeof(PnGestureState) == 0x60, "GestureState is 0x60 bytes");

// The front ends' touches (the Mac mouse, the iPhone's screen) go through dm_touch_set, which DM_REC sees (hle_hid.c sets the observer); DM_KEYS and DM_CTL touch through
// dm_touch_script, which it does not, so a recording never holds scripted input
void (*_Atomic dm_touch_observer)(const dm_touch *t, int n);
void dm_touch_set(const dm_touch *t, int n) {
    dm_touch_script(t, n);
    void (*o)(const dm_touch *, int) = atomic_load_explicit(&dm_touch_observer, memory_order_relaxed); if (o) o(t, n);
}
void dm_touch_script(const dm_touch *t, int n) { pn_hz_touch_set((const PnTouch *)t, n); }

// Fill one TouchScreenState<max> (out is 0x10 + 0x28 * max bytes; max 1 to 16); now_ns is used for delta_time. Returns the number of touch points written
int touch_fill_n(void *out, int max, uint64_t now_ns) {
    int k = pn_hz_touch_read(out, max, now_ns);
    // DM_TOUCH_LOG=1 (acceptance diagnostics): each read with non-zero touch points logs one line -- sample number, touch count, and for each point finger_id / panel x,y / attributes (1 Start, 2 End); capped at 500 lines
    static int lg = -1, nl; if (lg < 0) lg = pn_env_get("DM_TOUCH_LOG") != NULL;
    if (lg && k && nl < 500) {
        const uint8_t *o = out; int64_t samp; memcpy(&samp, o, 8);
        char b[256]; int m = snprintf(b, sizeof b, "touch read sample %lld points %d", (long long)samp, k);
        for (int i = 0; i < k && m < (int)sizeof b - 40; i++) { int32_t v[4]; memcpy(v, o + 0x10 + 0x28 * i + 0x08, 16);
            m += snprintf(b + m, sizeof b - m, " | #%d (%d,%d) attribute %d", v[1], v[2], v[3], v[0]); }
        LOG("%s", b); if (++nl == 500) LOG("DM_TOUCH_LOG reached 500 lines, logging stopped");
    }
    return k;
}
int touch_fill(void *out, uint64_t now_ns) { return touch_fill_n(out, 16, now_ns); }   // TouchScreenState<16>, 0x290 bytes

// Fill up to n GestureStates, newest first; returns how many (nn::hid::GetGestureStates; first needed by Taiko Risshiden V DX, which takes its taps, pans and swipes only from there)
int gesture_fill(void *out, int n, uint64_t now_ns) {
    bool added; int k = pn_hz_gestures_read(out, n, now_ns, &added);
    static int lg = -1, nl; if (lg < 0) lg = pn_env_get("DM_TOUCH_LOG") != NULL;   // DM_TOUCH_LOG=1 also logs each gesture entry (up to 500 lines)
    if (lg && added && nl < 500) {
        PnGestureState s; memcpy(&s, out, sizeof s); nl++;
        LOG("gesture #%lld context %lld type %d (%d,%d) delta (%d,%d) points %d attributes %#x direction %d", (long long)s.sample, (long long)s.context, s.kind, s.x, s.y, s.delta_x, s.delta_y,
            s.point_count, s.attributes, s.direction);
    }
    return k;
}

// GetTouchScreenStates (hle_hid.c touch_states): every entry the game asks for (at most 16), newest first. read(state, N): one TouchScreenState<N> read (hle_hid.c touch_read)
int touch_history(void *s, int N, int n, void (*read)(void *, int)) { return pn_hz_touch_history(s, N, n, read); }
