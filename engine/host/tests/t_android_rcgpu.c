// PEANUTS: unit tests for vka_rc_plan / vka_rc_pred (vka_rcgpu.h, DM_VK_RC_GPU): with the GPU off every condition is decided as the replay always has (rc_known:
// known && (mode ? x == y : x != y)); with it on only a condition with a memory side goes to the GPU, and the predicate it computes is NVN's comparison on the values the
// GPU reads, the known sides as given. t_android_rcgpu_vk (make android-rcgpu-vk) runs the predicate pass itself on a desktop Vulkan device
#include "../../gfx/vk_android/vka_rcgpu.h"

#include <assert.h>
#include <stdio.h>

static int old_rule(int mode, int known_a, uint64_t x, int known_b, uint64_t y) { int known = known_a && known_b; return known && (mode ? x == y : x != y); }

int main(void) {
    static const uint64_t vals[] = {0, 1, 0xffff, 0x100000000ull, ~0ull};
    enum { NV = sizeof vals / sizeof vals[0] };
    int gpu_cases = 0;
    for (int mode = 0; mode <= 1; mode++)
        for (int ka = 0; ka < 3; ka++) for (int kb = 0; kb < 3; kb++)
            for (int i = 0; i < NV; i++) for (int j = 0; j < NV; j++)
                for (int gpu = 0; gpu <= 1; gpu++) {
                    vka_rcs a = {ka, vals[i]}, b = {kb, vals[j]}; int skip = -1; uint32_t fl = 99;
                    int g = vka_rc_plan(mode, a, b, gpu, &skip, &fl);
                    // The record-time answer is the old rule, a memory side counting as known (its value read now), whatever the GPU does
                    assert(skip == old_rule(mode, ka != VKA_RCS_UNKNOWN, vals[i], kb != VKA_RCS_UNKNOWN, vals[j]));
                    int want_gpu = gpu && ka != VKA_RCS_UNKNOWN && kb != VKA_RCS_UNKNOWN && (ka == VKA_RCS_MEM || kb == VKA_RCS_MEM);
                    assert(g == want_gpu);
                    if (!g) { assert(fl == 0); continue; }
                    gpu_cases++;
                    assert(!!(fl & VKA_RCF_NOT_EQUAL) == mode && !!(fl & VKA_RCF_A_MEM) == (ka == VKA_RCS_MEM) && !!(fl & VKA_RCF_B_MEM) == (kb == VKA_RCS_MEM));
                    // Memory unchanged since record time: the GPU draws exactly when the replay would have
                    assert(vka_rc_pred(fl, vals[i], vals[j], vals[i], vals[j]) == (uint32_t)!skip);
                    // Memory written by GPU work ahead of the condition: the GPU compares the new value, the known side as recorded
                    for (int k = 0; k < NV; k++) {
                        uint64_t ma = ka == VKA_RCS_MEM ? vals[k] : 0xdead, mb = kb == VKA_RCS_MEM ? vals[(k + 1) % NV] : 0xbeef;
                        uint64_t x = ka == VKA_RCS_MEM ? ma : vals[i], y = kb == VKA_RCS_MEM ? mb : vals[j];
                        assert(vka_rc_pred(fl, vals[i], vals[j], ma, mb) == (uint32_t)(mode ? x != y : x == y));
                    }
                }
    assert(gpu_cases > 0);
    // Portal 2's case: a pair no report writes reads 0 / 0 when recorded and 0xffff / 0 when the GPU gets there; RENDER_IF_NOT_EQUAL
    { vka_rcs a = {VKA_RCS_MEM, 0}, b = {VKA_RCS_MEM, 0}; int skip; uint32_t fl;
      assert(vka_rc_plan(1, a, b, 0, &skip, &fl) == 0 && skip == 1);   // GPU off: skipped at record time (the furniture vanished)
      assert(vka_rc_plan(1, a, b, 1, &skip, &fl) == 1 && skip == 1 && fl == (VKA_RCF_NOT_EQUAL | VKA_RCF_A_MEM | VKA_RCF_B_MEM));
      assert(vka_rc_pred(fl, 0, 0, 0xffff, 0) == 1); }   // the GPU draws it
    // Tears of the Kingdom's case: rec is a timestamp report in flight (known 0), rec + 16 never written; RENDER_IF_NOT_EQUAL
    { vka_rcs a = {VKA_RCS_KNOWN, 0}, b = {VKA_RCS_MEM, 0}; int skip; uint32_t fl;
      assert(vka_rc_plan(1, a, b, 1, &skip, &fl) == 1 && skip == 1 && fl == (VKA_RCF_NOT_EQUAL | VKA_RCF_B_MEM));
      assert(vka_rc_pred(fl, 0, 0, 1234, 0) == 0); }   // rec + 16 still 0 at GPU time: skipped, as at record time; the known side is not read from memory
    // An unknown side (a counted query in flight, a constant counter): the block draws and the GPU is not asked
    { vka_rcs a = {VKA_RCS_UNKNOWN, 0}, b = {VKA_RCS_MEM, 0}; int skip; uint32_t fl;
      assert(vka_rc_plan(0, a, b, 1, &skip, &fl) == 0 && skip == 0 && fl == 0); }
    printf("t_android_rcgpu: ok (%d plans the GPU decides)\n", gpu_cases);
    return 0;
}
