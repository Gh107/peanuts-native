// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/touch.rs against the C it was ported from (services.h): random touches of the front end and of a script, read in the three ways hle_hid.c does, with
// DM_TOUCH_LOG and an observer. What a read gives is compare_touch.c's and engine/host/tests/t_touch*.c's. Built and run by tests/test_services_old_c.py.
#include "services.h"
void *guest_sym(const char *name) { TRACE("<sym %s>", name); abort(); }   // no module is asked here
#include "front.h"
#define dm_touch_observer old_dm_touch_observer
#define dm_touch_set old_dm_touch_set
#define dm_touch_script old_dm_touch_script
#define touch_fill_n old_touch_fill_n
#define gesture_fill old_gesture_fill
#define touch_history old_touch_history
void dm_touch_script(const dm_touch *t, int n);
#include "../../../../archive/c-reference/engine/host/hle_touch.c"
#undef dm_touch_observer
#undef dm_touch_set
#undef dm_touch_script
#undef touch_fill_n
#undef gesture_fill
#undef touch_history
extern void (*_Atomic dm_touch_observer)(const dm_touch *t, int n);
int touch_fill_n(void *, int, uint64_t), gesture_fill(void *, int, uint64_t), touch_history(void *, int, int, void (*)(void *, int));
#define F(name) (is_rust ? name : old_##name)
static uint64_t now = 1000000000;
static void observer(const dm_touch *t, int n) { TRACE("<seen %d:", n); for (int i = 0; i < n; i++) TRACE(" %u %a %a", t[i].id, t[i].x, t[i].y); TRACE(">"); }
static void read_one(void *s, int n) { F(touch_fill_n)(s, n, now); }
static void random_touches(int rust, const void *arg) {
    is_rust = rust; env("DM_TOUCH_LOG", arg); static uint8_t s[16 * 0x290];
    for (int step = 0; step < 6000; step++) {
        dm_touch t[16]; int n = R(3) ? R(3) : R(17); for (int i = 0; i < n; i++) t[i] = (dm_touch){(uint32_t)i, (float)R(1300) / 1280, (float)R(740) / 720};
        if (step == 50) atomic_store(rust ? &dm_touch_observer : &old_dm_touch_observer, observer);
        now += (uint64_t)R(40) * 1000000; memset(s, 0x5a, sizeof s);
        switch (R(6)) {
            case 0: F(dm_touch_set)(t, n); break;
            case 1: F(dm_touch_script)(t, n); break;
            case 2: case 3: TRACE("%d", F(touch_fill_n)(s, R(17), now)); dump("", s, 0x290); break;
            case 4: TRACE("%d", F(gesture_fill)(s, R(17), now)); dump("", s, 0x180); break;
            case 5: { int max = 1 + R(16); TRACE("%d", F(touch_history)(s, max, R(18), read_one)); dump("", s, 0x400); } break;
        }
        TRACE("\n");
    }
}
int main(void) {
    same_trace("logged", random_touches, "", "DM_TOUCH_LOG reached 500 lines, logging stopped", 0);
    same_trace("not logged", random_touches, NULL, "<seen 2: 0 ", 0);
    return done("touch");
}
