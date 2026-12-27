// unit tests for pn_vkb_oq_sysmem_aspect (crates/rt-vk-backend/src/exec/queries.rs, DM_VK_OQ_SYSMEM).
#include "../../include/pn_vk_backend.h"

#include <assert.h>
#include <stdio.h>

int main(void) {
    enum { QCOM = 0, TU = 1 };   // the HAL's oq_sysmem default: off on Qualcomm's driver, on on Turnip
    // Every combination: an aspect only with the mode on for this driver, the device's feedback loops, a draw that begins a query, and the pass not announced yet.
    for (uint32_t mode = 0; mode <= 3; mode++)
        for (int drv = 0; drv <= 1; drv++)
            for (int fb = 0; fb <= 1; fb++)
                for (int b = 0; b <= 1; b++)
                    for (int done = 0; done <= 1; done++)
                        for (int hc = 0; hc <= 1; hc++)
                            for (int hd = 0; hd <= 1; hd++) {
                                bool id = drv ? TU != 0 : QCOM != 0;
                                uint32_t got = pn_vkb_oq_sysmem_aspect(mode, id, fb != 0, b != 0, done != 0, hc != 0, hd != 0);
                                bool applies = (mode == 2 || (mode == 1 && id)) && fb && b && !done;
                                uint32_t want = !applies ? 0u : hc ? (uint32_t)PN_VKB_OQS_COLOR : hd ? (uint32_t)PN_VKB_OQS_DEPTH : 0u;
                                assert(got == want);
                            }
    // Off by default.
    assert(pn_vkb_oq_sysmem_aspect(0, TU != 0, true, true, false, true, true) == 0);
    // 1: Turnip only.
    assert(pn_vkb_oq_sysmem_aspect(1, TU != 0, true, true, false, true, true) == PN_VKB_OQS_COLOR);
    assert(pn_vkb_oq_sysmem_aspect(1, QCOM != 0, true, true, false, true, true) == 0);
    // A depth-only pass (occlusion boxes into depth alone) names depth.
    assert(pn_vkb_oq_sysmem_aspect(1, TU != 0, true, true, false, false, true) == PN_VKB_OQS_DEPTH);
    // Once per pass, and only on the draw that begins a query.
    assert(pn_vkb_oq_sysmem_aspect(1, TU != 0, true, true, true, true, true) == 0);
    assert(pn_vkb_oq_sysmem_aspect(1, TU != 0, true, false, false, true, true) == 0);
    // No feedback loop dynamic state on the device: nothing to announce.
    assert(pn_vkb_oq_sysmem_aspect(2, QCOM != 0, false, true, false, true, true) == 0);
    printf("t_android_oqsys: ok\n");
    return 0;
}
