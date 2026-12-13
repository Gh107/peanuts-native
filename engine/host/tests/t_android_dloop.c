// PEANUTS: unit tests for vka_dloop_action (vka_dloop.h, DM_VK_DLOOP_KEEP) and vka_dfeed_split (DM_VK_DEPTH_FEEDBACK_SPLIT).
#include "../../gfx/vk_android/vka_dloop.h"

#include <assert.h>
#include <stdio.h>

int main(void) {
    // All 16 combinations of (ds, dw_d, fb_loop, dloop_keep).
    for (int ds = 0; ds <= 1; ds++) {
        for (int dw_d = 0; dw_d <= 1; dw_d++) {
            for (int fb = 0; fb <= 1; fb++) {
                for (int keep = 0; keep <= 1; keep++) {
                    vka_dread_act got = vka_dloop_action(ds, dw_d, fb, keep);
                    vka_dread_act want = !ds ? VKA_DREAD_NONE
                                             : (dw_d && (fb || keep)) ? VKA_DREAD_KEEP
                                                                      : VKA_DREAD_MARK;
                    assert(got == want);
                }
            }
        }
    }

    // Default (dloop_keep=0) without fb_loop marks R.dread on simultaneous depth read+write.
    assert(vka_dloop_action(1, 1, 0, 0) == VKA_DREAD_MARK);
    // Opt-in (dloop_keep=1) without fb_loop keeps the pass open on simultaneous depth read+write.
    assert(vka_dloop_action(1, 1, 0, 1) == VKA_DREAD_KEEP);
    // Read-only depth sampler (dw_d=0) always marks R.dread even when dloop_keep=1 or fb_loop=1.
    assert(vka_dloop_action(1, 0, 0, 1) == VKA_DREAD_MARK);
    assert(vka_dloop_action(1, 0, 1, 1) == VKA_DREAD_MARK);

    // vka_dfeed_split: every combination of (ds, dwrote, act, on)
    for (int ds = 0; ds <= 1; ds++)
        for (int wr = 0; wr <= 1; wr++)
            for (int a = VKA_DREAD_NONE; a <= VKA_DREAD_KEEP; a++)
                for (int on = 0; on <= 1; on++)
                    assert(vka_dfeed_split(ds, wr, (vka_dread_act)a, on) == (on && ds && wr && a != VKA_DREAD_KEEP));
    // A decal: samples the depth earlier draws of its pass wrote, writes none: the pass ends before it.
    assert(vka_dfeed_split(1, 1, vka_dloop_action(1, 0, 1, 0), 1));
    assert(vka_dfeed_split(1, 1, vka_dloop_action(1, 0, 0, 0), 1));
    // The same draw first in its pass (nothing written yet, or a pass begun with LOAD after the split): no split, so no second split.
    assert(!vka_dfeed_split(1, 0, vka_dloop_action(1, 0, 1, 0), 1));
    // A draw that samples and writes depth with the loop announced (DOOM's Pre-Z under fb_loop): kept in its pass, as before.
    assert(!vka_dfeed_split(1, 1, vka_dloop_action(1, 1, 1, 0), 1));
    assert(!vka_dfeed_split(1, 1, vka_dloop_action(1, 1, 0, 1), 1));
    // The same draw without fb_loop and without DM_VK_DLOOP_KEEP (marks R.dread): the earlier writes are ended first.
    assert(vka_dfeed_split(1, 1, vka_dloop_action(1, 1, 0, 0), 1));
    // A draw that samples no attachment: never.
    assert(!vka_dfeed_split(0, 1, vka_dloop_action(0, 1, 1, 1), 1));
    // DM_VK_DEPTH_FEEDBACK_SPLIT=0: never.
    assert(!vka_dfeed_split(1, 1, VKA_DREAD_MARK, 0));

    printf("t_android_dloop: ok\n");
    return 0;
}
