#pragma once
#include "../../include/pn_framegen.h"

// The Rust pacer owns frame_count, warm_streak and the previous generation count.
static inline PnFgPaceOutput vka_fg_pace_step(PnFgPacer *pacer, size_t capacity, int mult, int target,
                                             double period, uint64_t rns, double now, double acq_s, double game_wait_s) {
    PnFgPaceInput input = {capacity, mult, target, period, rns, now, acq_s, game_wait_s};
    PnFgPaceOutput out;
    pn_fg_pacer_step(pacer, &input, &out);
    return out;
}

// A fence wait in steps that stops once the GPU is hung (vka_framegen.c, as vka_present.c present_one's loop): a hung GPU on these drivers may never signal the fence
// nor report a lost device. wait(arg) is one step (vkWaitForFences with a 100 ms timeout); the result is its last one, `timeout` when the wait gave up on a hang
static inline int vka_fg_wait_bounded(int (*wait)(void *), int (*hung)(void), void *arg, int timeout) {
    int r;
    while ((r = wait(arg)) == timeout && !hung()) {}
    return r;
}
