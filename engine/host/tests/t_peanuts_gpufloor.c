// t_peanuts_gpufloor: the KGSL floor's beat (peanuts_gpufloor.c, included) keeps its interval from the caller's ms argument (vka_dev.c vka_gpu_floor reads
// PN_GPU_FLOOR_BEAT_MS through VKA_ENV): no beat within ms of the last one, a beat after it, ms 0 at every call, none with no floor or once switched off. The
// beat's command goes to fd -1 here, so each beat is a refused submission (g_fail), and four refusals switch it off, as on a kernel that refuses it.
#include "../../peanuts/peanuts_gpufloor.c"
#include <assert.h>
#include <stdio.h>

static void nap_ms(int ms) { struct timespec ts = {0, ms * 1000000L}; nanosleep(&ts, NULL); }

int main(void) {
    g_state = 1; g_fd = -1;                              // set up already (its command refused: fd -1)
    g_last_ns = mono_ns();
    peanuts_gpu_floor_beat(50, 1000); assert(g_fail == 0);   // within 1000 ms of the last beat: none
    peanuts_gpu_floor_beat(50, 0); assert(g_fail == 1);      // ms 0: a beat at every call
    uint64_t last = g_last_ns; assert(last != 0);
    peanuts_gpu_floor_beat(50, 8); assert(g_fail == 1 && g_last_ns == last);   // 8 ms not passed yet
    nap_ms(10);
    peanuts_gpu_floor_beat(50, 8); assert(g_fail == 2 && g_last_ns > last);    // passed: a beat
    peanuts_gpu_floor_beat(0, 0); assert(g_fail == 2);                          // no floor: none
    peanuts_gpu_floor_beat(50, 0); peanuts_gpu_floor_beat(50, 0); assert(g_fail == 4 && g_state == -1);   // the fourth refusal switches it off
    peanuts_gpu_floor_beat(50, 0); assert(g_fail == 4);                         // off: none
    puts("t_peanuts_gpufloor: the beat's interval from the caller, no floor, refusals: all passed");
    return 0;
}
