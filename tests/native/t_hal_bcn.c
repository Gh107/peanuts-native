// SPDX-License-Identifier: GPL-3.0-only
// Host ABI checks for the Vulkan HAL and the software BCn decoder.
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "vka_hal.h"
#include "pn_texture.h"

static uint16_t f32_to_f16_ref(float f) {
    uint32_t u;
    memcpy(&u, &f, 4);
    return (uint16_t)(((u >> 16) & 0x8000u) | ((((u >> 23) & 0xFFu) - 127 + 15) << 10) | ((u & 0x7FFFFFu) >> 13));
}

int main(void) {
    /* Readiness runs before HAL initialization. Only Qualcomm Stock on Vulkan 1.3+ prefers fd aliasing. */
    const uint32_t vk13 = (1u << 22) | (3u << 12);
    assert(!strcmp(vka_hal_mem_strategy_name_of(8, 0x5143, vk13, 1, 1), "ExportedAlias"));
    assert(!strcmp(vka_hal_mem_strategy_name_of(8, 0x5143, vk13 - 1, 1, 1), "PlacedMap"));
    assert(!strcmp(vka_hal_mem_strategy_name_of(18, 0x5143, vk13, 1, 1), "PlacedMap"));
    assert(!strcmp(vka_hal_mem_strategy_name_of(8, 0x5143, vk13, 0, 0), "ShadowBufferPool"));

    /* 1. HAL classification + overrides */
    vka_hal_init(18, 0x5143, (1u << 22) | (3u << 12), 1, 0, 1);
    assert(vka_hal_backend() == VKA_BACKEND_TURNIP);
    assert(vka_hal_mem_strategy() == VKA_MEM_PLACED);
    assert(vka_hal_bcn_fallback() == 0);
    assert(strcmp(vka_hal_backend_name(), "TurnipAdreno") == 0);
    assert(strcmp(vka_hal_mem_name(), "PlacedMap") == 0);

    vka_hal_init(9, 0x13b5, (1u << 22) | (2u << 12), 0, 0, 0);
    assert(vka_hal_backend() == VKA_BACKEND_MALI_STOCK);
    assert(vka_hal_mem_strategy() == VKA_MEM_SHADOW);
    assert(vka_hal_bcn_fallback() == 1);
    assert(strcmp(vka_hal_mem_name(), "ShadowBufferPool") == 0);

    vka_hal_init(18, 0x5143, (1u << 22) | (3u << 12), 1, 1, 1);
    assert(vka_hal_mem_strategy() == VKA_MEM_PLACED);
    assert(vka_hal_bcn_fallback() == 0);
    vka_hal_reapply_overrides(1, 1);
    assert(vka_hal_mem_strategy() == VKA_MEM_SHADOW);
    assert(vka_hal_bcn_fallback() == 1);
    vka_hal_reapply_overrides(0, 0);
    assert(vka_hal_mem_strategy() == VKA_MEM_PLACED);
    assert(vka_hal_bcn_fallback() == 0);

    /* 1b. Per-format BCn mask, capability quirks, and device tiers */
    vka_hal_caps_in_t caps = {
        .has_occlusion_precise = 1,
        .driver_id = 21,
        .vendor_id = 0x144du,
        .api_version = (1u << 22) | (3u << 12),
        .placed = 1,
        .bcn_native = 1,
        .bcn_native_mask = 0x07u,
        .bcn_mask_probed = 1,
        .scaled_vertex_missing = 0u,
        .scaled_vertex_probed = 1,
        .has_d24_s8 = 0,
        .has_sampler_minmax = 1,
        .has_sparse_binding = 0,
        .max_push_constants_size = 128u,
        .subgroup_size = 64u,
        .ram_total_mb = 4096u,
    };
    vka_hal_init_caps(&caps);
    assert(vka_hal_backend() == VKA_BACKEND_XCLIPSE);
    assert(vka_hal_bcn_native() == 1);
    assert(vka_hal_bcn_fallback() == 1);
    assert(vka_hal_bcn_mask() == 0x07u);
    assert(vka_hal_bcn_needs_fallback(0x42) == 0);
    assert(vka_hal_bcn_needs_fallback(0x48) == 0);
    assert(vka_hal_bcn_needs_fallback(0x49) == 1);
    assert(vka_hal_bcn_needs_fallback(0x4D) == 1);
    assert(vka_hal_bcn_needs_fallback(0x50) == 1);
    assert(vka_hal_bcn_needs_fallback(0x25) == 0);
    assert((vka_hal_quirks() & PN_QUIRK_NO_D24_S8) != 0);
    assert((vka_hal_quirks() & PN_QUIRK_SMALL_PUSH_CONSTANTS) != 0);
    assert((vka_hal_quirks() & PN_QUIRK_NO_SPARSE_BINDING) != 0);
    assert((vka_hal_quirks() & PN_QUIRK_SCALED_VERTEX_CVT) == 0);
    assert(vka_hal_device_tier() == VKA_TIER_LOW_MEM);
    assert(vka_hal_tex_cache_budget_mb() == 256u);
    assert(vka_hal_get()->tex_cache_budget_mb == 256u);
    assert(vka_hal_get()->staging_budget_mb == 32u);
    assert(vka_hal_get()->packer_recommended_workers == 1u);
    assert(vka_hal_get()->packer_mem_budget_mb == 768u);

    vka_hal_reapply_overrides(1, 1);
    assert(vka_hal_bcn_mask() == 0u);
    assert(vka_hal_bcn_needs_fallback(0x42) == 1);
    vka_hal_reapply_overrides(0, 0);
    assert(vka_hal_bcn_mask() == 0x07u);
    assert(vka_hal_bcn_needs_fallback(0x42) == 0);
    assert(vka_hal_bcn_needs_fallback(0x4D) == 1);

    /* 1c. Adaptive thermal & memory-pressure controller */
    vka_adapt_state_t ast;
    vka_adapt_advice_t adv;
    vka_hal_adapt_init(&ast, 80u);
    vka_adapt_sample_t cool = {500, 0u, 3000u, 8192u, 166u, 166u};
    assert(vka_hal_adapt_step(&ast, &cool, &adv) == 1);
    assert(adv.thermal_level == VKA_THERMAL_COOL && adv.lsfg_flow_pct == 80u && adv.pause_lsfg == 0);

    vka_adapt_sample_t crit = {860, 4u, 350u, 8192u, 250u, 166u};
    assert(vka_hal_adapt_step(&ast, &crit, &adv) == 1);
    assert(adv.thermal_level == VKA_THERMAL_CRITICAL && adv.mem_pressure == VKA_MEM_PRESSURE_CRITICAL);
    assert(adv.pause_lsfg == 1 && adv.lsfg_flow_pct == 0u && adv.staging_burst_pct == 25u);
    assert(adv.cache_trim_level == 2u && adv.gpu_floor_cap_pct == 0u);

    for (int i = 0; i < 2; i++) {
        assert(vka_hal_adapt_step(&ast, &cool, &adv) == 1);
        assert(adv.thermal_level == VKA_THERMAL_CRITICAL && adv.mem_pressure == VKA_MEM_PRESSURE_CRITICAL);
    }
    assert(vka_hal_adapt_step(&ast, &cool, &adv) == 1);
    assert(adv.thermal_level == VKA_THERMAL_HOT && adv.mem_pressure == VKA_MEM_PRESSURE_TIGHT);
    assert(adv.lsfg_flow_pct == (80u * 65u) / 100u && adv.gpu_floor_cap_pct == 40u);

    /* 2. BC1 solid white exactness (conformance tex.rgba_bcn pattern) */
    uint8_t bc1_white[8] = {0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00};
    uint8_t rgba[4 * 4 * 4];
    assert(pn_bcn_decode_pitched(0x42, 4, 4, 1, bc1_white, 8, rgba, 16) == 1);
    for (int i = 0; i < 64; i++) assert(rgba[i] == 255);

    /* 3. BC1 punchthrough alpha */
    uint8_t bc1_alpha[8] = {0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF};
    assert(pn_bcn_decode_pitched(0x42, 4, 4, 1, bc1_alpha, 8, rgba, 16) == 1);
    assert(rgba[3] == 0);

    /* 4. BC4 UNORM endpoints */
    uint8_t bc4[8] = {200, 60, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00}; /* texel0=0 -> 200, texel1=1 -> 60 */
    uint8_t r8[16];
    assert(pn_bcn_decode_pitched(0x49, 4, 4, 1, bc4, 8, r8, 4) == 1);
    assert(r8[0] == 200 && r8[1] == 60);

    /* 5. BC5 UNORM R+G endpoints */
    uint8_t bc5[16] = {180, 180, 0,0,0,0,0,0, 90, 90, 0,0,0,0,0,0};
    uint8_t rg8[16 * 2];
    assert(pn_bcn_decode_pitched(0x4B, 4, 4, 1, bc5, 16, rg8, 8) == 1);
    assert(rg8[0] == 180 && rg8[1] == 90);

    /* 6. BC7 mode 6 solid white */
    uint8_t bc7_solid[16] = {0};
    /* mode 6 bit pattern: bits0..5=0, bit6=1 -> 0x40, fill 7-bit endpoints high -> alpha=255 */
    bc7_solid[0] = 0x40;
    for (int i = 1; i < 10; i++) bc7_solid[i] = 0xFF;
    assert(pn_bcn_decode_pitched(0x4D, 4, 4, 1, bc7_solid, 16, rgba, 16) == 1);
    assert(rgba[0] >= 254 && rgba[3] >= 254);

    /* 7. BC6H valid output */
    uint8_t bc6[16] = {0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0};
    uint16_t rgba16[16 * 4];
    assert(pn_bcn_decode_pitched(0x50, 4, 4, 1, bc6, 16, (uint8_t *)rgba16, 32) == 1);
    assert(rgba16[3] == f32_to_f16_ref(1.0f));
    return 0;
}
