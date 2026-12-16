// PEANUTS: unit tests for vka_oq_sysmem_aspect (vka_oqsys.h, DM_VK_OQ_SYSMEM).
#include "../../gfx/vk_android/vka_oqsys.h"

#include <assert.h>
#include <stdio.h>

int main(void) {
    enum { QCOM = 0, TU = 1 };   // the HAL's oq_sysmem default: off on Qualcomm's driver, on on Turnip
    // Every combination: an aspect only with the mode on for this driver, the device's feedback loops, a draw that begins a query, and the pass not announced yet.
    for (int mode = 0; mode <= 2; mode++)
        for (int drv = 0; drv <= 1; drv++)
            for (int fb = 0; fb <= 1; fb++)
                for (int b = 0; b <= 1; b++)
                    for (int done = 0; done <= 1; done++)
                        for (int hc = 0; hc <= 1; hc++)
                            for (int hd = 0; hd <= 1; hd++) {
                                int id = drv ? TU : QCOM;
                                unsigned got = vka_oq_sysmem_aspect(mode, id, fb, b, done, hc, hd);
                                int applies = (mode == 2 || (mode == 1 && id == TU)) && fb && b && !done;
                                unsigned want = !applies ? 0u : hc ? (unsigned)VKA_OQS_COLOR : hd ? (unsigned)VKA_OQS_DEPTH : 0u;
                                assert(got == want);
                            }
    // Off by default.
    assert(vka_oq_sysmem_aspect(0, TU, 1, 1, 0, 1, 1) == 0);
    // 1: Turnip only.
    assert(vka_oq_sysmem_aspect(1, TU, 1, 1, 0, 1, 1) == VKA_OQS_COLOR);
    assert(vka_oq_sysmem_aspect(1, QCOM, 1, 1, 0, 1, 1) == 0);
    // A depth-only pass (occlusion boxes into depth alone) names depth.
    assert(vka_oq_sysmem_aspect(1, TU, 1, 1, 0, 0, 1) == VKA_OQS_DEPTH);
    // Once per pass, and only on the draw that begins a query.
    assert(vka_oq_sysmem_aspect(1, TU, 1, 1, 1, 1, 1) == 0);
    assert(vka_oq_sysmem_aspect(1, TU, 1, 0, 0, 1, 1) == 0);
    // No feedback loop dynamic state on the device: nothing to announce.
    assert(vka_oq_sysmem_aspect(2, QCOM, 0, 1, 0, 1, 1) == 0);
    printf("t_android_oqsys: ok\n");
    return 0;
}
