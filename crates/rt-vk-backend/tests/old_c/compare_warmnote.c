// SPDX-License-Identifier: GPL-3.0-only
// The "Preparing graphics" notice in Rust (src/warm_notice.rs) against the C it was (old_warmnote.h, asked as vka_exec.c warm_frame did): the same random runs on both, and the
// same count shown after every frame. It also fails when the notice never came or never went. Built and run by tests/test_warmnote_old_c.py.
#include "pn_vk_backend.h"
#include "old_warmnote.h"
#include <stdio.h>
static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) (rnd() % (n))
int main(void) {
    uint64_t frames = 0, came = 0, went = 0;
    for (int run = 0; run < 20000; run++) {
        vkwarm a = {0}; PnVkbWarmNotice b = {0};
        uint64_t frame = R(3) ? R(1200) : 0, warm = R(10) ? 0 : ~0ull - R(50);   // now and then a counter that passes the end of 64 bits
        int waiting = 0, before = 0;
        for (int s = 0; s < 400; s++, frames++) {
            if (!R(40)) waiting = R(3) ? (int)R(600) : -(int)R(4);
            if (!R(R(2) ? 3 : 60)) warm += R(30);
            int on = vkwarm_step(&a, frame, warm, waiting), x = on ? a.waiting : 0, y = pn_vkb_warm_notice(&b, frame, warm, waiting);
            if (x != y || a.f0 != b.f0 || a.warm0 != b.warm0) { printf("DIFF: run %d, step %d: %d %d\n", run, s, x, y); return 1; }
            came += y && !before; went += !y && before; before = y;
            frame += R(50) ? 1 : R(3 * VKW_WINDOW);
        }
    }
    printf("%llu frames, the notice came %llu times and went %llu times: the same\n", (unsigned long long)frames, (unsigned long long)came, (unsigned long long)went);
    return !came || !went;
}
