// SPDX-License-Identifier: GPL-3.0-only
// The automatic defaults by driver: the C they were (archive/c-reference, vka_auto.h) and crates/rt-gpu-hal/src/auto_defaults.rs must give the same rules, in the same order, and the same
// bytes of log text, for made-up defaults, every driver's own defaults, and buffers of every size
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "vka_auto.h"

static uint64_t g_seed = 0x9e3779b97f4a7c15ull;
static uint32_t rnd(void) { g_seed ^= g_seed << 13; g_seed ^= g_seed >> 7; g_seed ^= g_seed << 17; return (uint32_t)(g_seed >> 16); }
static unsigned long g_cases, g_rules;

static void fail(const char *what) { printf("compare_auto: %s differ after %lu cases\n", what, g_cases); exit(1); }
static void compare(const PnBackendDefaults *d, unsigned f, int scaled, int driver_id, const char *name, int max) {
    const vka_auto_in in = {.driver_id = driver_id, .d = d, .mesh_ext = f & 1, .memu = f >> 1 & 1, .vin_dyn_ext = f >> 2 & 1, .prof_one_lane = (f >> 3 & 1) * 3,
                            .prof_prepass_cut = (f >> 4 & 1) * 2, .prof_push_desc_off = f >> 5 & 1, .scaled_missing = scaled};
    const PnHalAutoFacts facts = {.mesh_ext = in.mesh_ext, .memu = in.memu, .vin_dyn_ext = in.vin_dyn_ext, .prof_one_lane = in.prof_one_lane, .prof_prepass_cut = in.prof_prepass_cut,
                                  .prof_push_desc_off = in.prof_push_desc_off, .scaled_missing = (uint32_t)in.scaled_missing};
    vka_auto_rule o[24]; PnHalAutoRule r[24];
    memset(r, 0x5a, sizeof r);
    int n = vka_auto_rules(&in, o, max);
    if (pn_hal_auto_rules(d, &facts, r, (size_t)max) != (size_t)n) fail("the numbers of rules");
    for (size_t i = (size_t)n * sizeof *r; i < sizeof r; i++) if (((const uint8_t *)r)[i] != 0x5a) fail("the bytes past the last rule");
    for (int i = 0; i < n; i++) {
        if (strcmp(o[i].key, r[i].key) || strcmp(o[i].val, r[i].val) || !o[i].why != !r[i].why || (o[i].why && strcmp(o[i].why, r[i].why))) fail("the rules");
        char a[256], b[256];
        size_t size = g_cases % 4 ? sizeof a : rnd() % 200;   // (cut off as snprintf cuts it)
        memset(a, 0x33, sizeof a); memset(b, 0x33, sizeof b);
        vka_auto_line(a, size, &o[i], driver_id, name);
        pn_hal_auto_line(b, size, &r[i], driver_id, name);
        if (memcmp(a, b, sizeof a)) fail("the lines");
        g_rules++;
    }
    g_cases++;
}

int main(void) {
    static const char *const names[] = {NULL, "", "turnip Mesa driver", "Qualcomm Technologies Inc. Adreno Vulkan Driver", "caf\xc3\xa9 \xff%s"};
    static const uint32_t waits[] = {0, 1, 30, 9999999, 12345678, 0x7fffffff, 0x80000000u, 0xffffffffu};
    for (int i = 0; i < 150000; i++) {   // made-up defaults
        PnBackendDefaults d = {0};
        uint32_t m = i % 3 ? rnd() : rnd() & rnd();   // (few rules as well as more than fit)
#define B(k) (m >> (k) & 1)
        d.mesh_through_compute = B(0); d.vin_dyn_off = B(1); d.dyn_filter = B(2); d.depth_only_blend = B(3); d.desc_lock = B(4); d.pso_single_slot = B(5); d.present_queue = B(6);
        d.zshare_big_color = B(7); d.fsr3_wave = B(8); d.subgroup_gs = B(9); d.shuffle_lds = B(10); d.quad_shfl = B(11); d.cs_warm = B(12); d.push_delta = B(13); d.one_lane_profile = B(14);
        d.gs_fill = B(15); d.img_decl = B(16); d.vin_scaled_cvt = B(17); d.subgroup_pin = B(18); d.mesh_prepass_skip = B(19); d.push_desc_profile_off = B(20);
        d.prewarm_threads = rnd() % 3; d.present_gate_wait_ms = waits[rnd() % 8];
        int max = i % 5 ? 16 : (int)(rnd() % 25);
        compare(&d, rnd(), rnd() % 2 ? 0 : (int)(rnd() % 7), i % 7 ? (int)(rnd() % 32) : (int)rnd(), names[rnd() % 5], max);
    }
    static const int32_t drivers[] = {8, 9, 18, 19, 20, 21, 3, 0};
    static const uint32_t versions[] = {0x802a4000u, 0x802fa029u, 0x80320000u, 0x80376006u, 49u << 22, 40u << 22, 26u << 22 | 99u << 12, 0};
    for (int b = 0; b < 8; b++) for (int k = 0; k < 8; k++) for (int v = 0; v < 8; v++) for (int a = 0; a < 8; a++) {   // the HAL's own
        const PnBackendDefaultsInput in = {.backend = (uint8_t)b, .driver_id = drivers[k], .driver_version = versions[v], .adreno_740 = a & 1, .adreno_810 = a >> 1 & 1, .adreno_735_750 = a >> 2 & 1};
        PnBackendDefaults d;
        if (!pn_hal_backend_defaults(&in, &d)) fail("no defaults: nothing to");
        for (unsigned f = 0; f < 64; f++) for (int s = 0; s < 2; s++) compare(&d, f, s * 6, drivers[k], names[f % 5], 16);
    }
    compare(NULL, 63, 6, 18, "x", 16);
    for (int i = 0; i < 200000; i++) {
        uint32_t version = i < 8 ? versions[i] : rnd(); size_t size = i % 2 ? 32 : rnd() % 16;
        char a[32], b[32]; memset(a, 0x33, sizeof a); memset(b, 0x33, sizeof b);
        vka_qcom_version(version, a, size); pn_hal_qcom_version(version, b, size);
        if (memcmp(a, b, sizeof a)) fail("the versions");
    }
    printf("compare_auto: ok, %lu cases, %lu rules\n", g_cases, g_rules);
    return 0;
}
