// PEANUTS: vka_imgdecl.h vkid_spv_scan: a module's storage images at set 0 with their declared VkFormats, the set 1 image left out, a wrong magic word returns 0.
// vkid_float_rule: which integer storage image over a float texture is read as a float image (formatted reads, raw reads of half / 32-bit float texels), which keeps its bits
#include <stdio.h>
#include <string.h>
#include "../../gfx/vk_android/vka_imgdecl.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

// Hand-assembled module: decorations first, then the types, then the variables. Bound 11.
// A (%8): r32ui, set 0 binding 1. B (%9): rgba8, set 0 binding 3. C (%10): r32ui, set 1 binding 2 (left out).
static const uint32_t mod[] = {
    0x07230203u, 0x00010000u, 0u, 11u, 0u,
    (4u << 16) | 71u, 8u, 33u, 1u,      // OpDecorate %8 Binding 1
    (4u << 16) | 71u, 8u, 34u, 0u,      // OpDecorate %8 DescriptorSet 0
    (4u << 16) | 71u, 9u, 33u, 3u,      // OpDecorate %9 Binding 3
    (4u << 16) | 71u, 9u, 34u, 0u,      // OpDecorate %9 DescriptorSet 0
    (4u << 16) | 71u, 10u, 33u, 2u,     // OpDecorate %10 Binding 2
    (4u << 16) | 71u, 10u, 34u, 1u,     // OpDecorate %10 DescriptorSet 1
    (3u << 16) | 22u, 1u, 32u,          // OpTypeFloat %1 32
    (9u << 16) | 25u, 2u, 1u, 1u, 0u, 0u, 0u, 2u, 33u,   // OpTypeImage %2 float 2D, Sampled 2, R32ui
    (9u << 16) | 25u, 3u, 1u, 1u, 0u, 0u, 0u, 2u, 4u,    // OpTypeImage %3 float 2D, Sampled 2, Rgba8
    (9u << 16) | 25u, 4u, 1u, 1u, 0u, 0u, 0u, 2u, 33u,   // OpTypeImage %4 float 2D, Sampled 2, R32ui
    (4u << 16) | 32u, 5u, 0u, 2u,       // OpTypePointer %5 UniformConstant %2
    (4u << 16) | 32u, 6u, 0u, 3u,       // OpTypePointer %6 UniformConstant %3
    (4u << 16) | 32u, 7u, 0u, 4u,       // OpTypePointer %7 UniformConstant %4
    (4u << 16) | 59u, 5u, 8u, 0u,       // OpVariable %8 (A)
    (4u << 16) | 59u, 6u, 9u, 0u,       // OpVariable %9 (B)
    (4u << 16) | 59u, 7u, 10u, 0u,      // OpVariable %10 (C)
};
#define MOD_N (sizeof mod / sizeof mod[0])

int main(void) {
    vkid_tab t;
    int n = vkid_spv_scan(mod, MOD_N, &t);
    CHECK(n == 2, "two storage images at set 0, got %d", n);
    CHECK(vkid_find(&t, 1) == 98, "binding 1 (r32ui) is VK_FORMAT_R32_UINT 98, got %u", vkid_find(&t, 1));
    CHECK(vkid_find(&t, 3) == 37, "binding 3 (rgba8) is VK_FORMAT_R8G8B8A8_UNORM 37, got %u", vkid_find(&t, 3));
    CHECK(vkid_find(&t, 2) == 0, "binding 2 (set 1) is left out, got %u", vkid_find(&t, 2));

    CHECK(vkid_vk_format(0) == 0, "Unknown maps to 0, got %u", vkid_vk_format(0));
    CHECK(vkid_vk_format(33) == 98, "SPIR-V R32ui (33) maps to 98, got %u", vkid_vk_format(33));
    CHECK(vkid_vk_format(4) == 37, "SPIR-V Rgba8 (4) maps to 37, got %u", vkid_vk_format(4));

    uint32_t bad[MOD_N];
    memcpy(bad, mod, sizeof mod);
    bad[0] = 0x07230204u;   // wrong magic
    CHECK(vkid_spv_scan(bad, MOD_N, &t) == 0, "wrong magic returns 0");

    // vkid_float_rule(decl, tex, tex_bytes, decl_views). VkFormat: R32_UINT 98, R32_SINT 99, R32_SFLOAT 100, R32G32_UINT 101, R32G32_SFLOAT 103, R32G32B32A32_UINT 107,
    // R32G32B32A32_SINT 108, R32G32B32A32_SFLOAT 109, R16G16_SFLOAT 83, R16G16B16A16_SFLOAT 97, R8G8B8A8_UNORM 37, B10G11R11_UFLOAT 122, R16G16B16A16_UNORM 91, R16_SFLOAT 76
    for (int dv = 0; dv <= 1; dv++) {
        // a formatted read (R32G32B32A32 declared) of a texel of another size: the floats, whatever the texture's float format (FINAL FANTASY RESONANCE binding 9)
        CHECK(vkid_float_rule(107, 97, 8, dv) == VKID_F_CAST, "formatted read of RGBA16F (views %d)", dv);
        CHECK(vkid_float_rule(108, 37, 4, dv) == VKID_F_CAST, "formatted read (sint) of RGBA8 (views %d)", dv);
        CHECK(vkid_float_rule(107, 122, 4, dv) == VKID_F_CAST, "formatted read of B10G11R11 (views %d)", dv);
        CHECK(vkid_float_rule(107, 76, 2, dv) == VKID_F_CAST, "formatted read of R16F (views %d)", dv);
        // a raw read of a texel whose bits only a view in the declared format gives: never floatized (Kirby Star Allies, Ocarina of Time, FIFA 18 image_raw32)
        CHECK(vkid_float_rule(98, 37, 4, dv) == VKID_F_NONE, "raw R32 of RGBA8 keeps its bits (views %d)", dv);
        CHECK(vkid_float_rule(98, 122, 4, dv) == VKID_F_NONE, "raw R32 of B10G11R11 keeps its bits (views %d)", dv);
        CHECK(vkid_float_rule(101, 91, 8, dv) == VKID_F_NONE, "raw R32G32 of RGBA16 UNORM keeps its bits (views %d)", dv);
        CHECK(vkid_float_rule(98, 97, 8, dv) == VKID_F_NONE, "raw R32 of an 8-byte RGBA16F texel (not its size) (views %d)", dv);
        CHECK(vkid_float_rule(101, 83, 4, dv) == VKID_F_NONE, "raw R32G32 of a 4-byte RG16F texel (not its size) (views %d)", dv);
        // nothing declared, or a declared float format, or no plain texel: as before
        CHECK(vkid_float_rule(0, 97, 8, dv) == VKID_F_NONE, "no declared format (views %d)", dv);
        CHECK(vkid_float_rule(100, 100, 4, dv) == VKID_F_NONE, "a float declared format (views %d)", dv);
        CHECK(vkid_float_rule(107, 97, 0, dv) == VKID_F_NONE, "no texel size (views %d)", dv);
    }
    // a raw read the size of the texel: its declared-format view gives the bits when views are on; without them the module packs halves / bit-casts 32-bit floats
    CHECK(vkid_float_rule(101, 97, 8, 1) == VKID_F_NONE, "raw R32G32 of RGBA16F with views: the R32G32_UINT view");
    CHECK(vkid_float_rule(101, 97, 8, 0) == VKID_F_H4, "raw R32G32 of RGBA16F without views: halves packed");
    CHECK(vkid_float_rule(98, 83, 4, 0) == VKID_F_H2, "raw R32 of RG16F without views: halves packed");
    CHECK(vkid_float_rule(98, 100, 4, 0) == VKID_F_CAST, "raw R32 of R32F without views: bit-cast");
    CHECK(vkid_float_rule(101, 103, 8, 0) == VKID_F_CAST, "raw R32G32 of RG32F without views: bit-cast");
    CHECK(vkid_float_rule(107, 109, 16, 0) == VKID_F_CAST, "raw R32G32B32A32 of RGBA32F without views: bit-cast");
    CHECK(vkid_float_rule(107, 109, 16, 1) == VKID_F_NONE, "R32G32B32A32 of RGBA32F with views: the R32G32B32A32_UINT view");
    CHECK(vkid_float_rule(98, 83, 4, 1) == VKID_F_NONE, "raw R32 of RG16F with views: the R32_UINT view");

    printf("t_android_imgdecl: %s\n", fails ? "FAILED" : "ok");
    return fails != 0;
}
