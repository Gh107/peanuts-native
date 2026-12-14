// PEANUTS(upstream-candidate): image-store-only draws vs raster colour writes in an open Vulkan render pass (engine/gfx/vk_android/vka_imgstore.h; vka_draw.c rp_begin).
// A loaded colour attachment written only by shader imageStore must keep storeOp DONT_CARE so TBDR tile flush does not overwrite the imageStore writes.
#include <stdio.h>
#include "../../gfx/vk_android/vka_imgstore.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    // Pass opened with attachment 0 loaded and storeOp DONT_CARE (c_load=0x1, c_dc=0x1)
    CHECK(vka_rp_keeps_color_store(0x1, 0x1, 0x0, 0x1) == 1, "image-only draw keeps DONT_CARE pass open");
    CHECK(vka_rp_keeps_color_store(0x1, 0x1, 0x1, 0x0) == 0, "raster draw after DONT_CARE must split pass to switch to STORE");
    CHECK(vka_rp_keeps_color_store(0x1, 0x1, 0x1, 0x1) == 0, "raster+image draw after DONT_CARE must split pass to switch to STORE");

    // Pass opened with attachment 0 raster-written/cleared (c_load=0x1, c_dc=0x0)
    CHECK(vka_rp_keeps_color_store(0x1, 0x0, 0x1, 0x0) == 1, "subsequent raster draw stays in STORE pass");
    CHECK(vka_rp_keeps_color_store(0x1, 0x0, 0x0, 0x1) == 0, "image-only draw into loaded STORE attachment must split pass to DONT_CARE");
    CHECK(vka_rp_keeps_color_store(0x1, 0x0, 0x1, 0x1) == 1, "draw with both raster and image alias keeps STORE");

    // Unloaded/discarded attachment (c_load=0x0, c_dc=0x0) or different attachment slots (0 vs 1)
    CHECK(vka_rp_keeps_color_store(0x0, 0x0, 0x0, 0x1) == 1, "image alias on non-loaded attachment does not force split");
    CHECK(vka_rp_keeps_color_store(0x1, 0x0, 0x0, 0x2) == 1, "image alias on attachment 1 does not split attachment 0 STORE pass");
    CHECK(vka_rp_keeps_color_store(0x3, 0x2, 0x1, 0x2) == 1, "att 0 raster (STORE) + att 1 image-only (DONT_CARE) stays in same pass");
    CHECK(vka_rp_keeps_color_store(0x3, 0x2, 0x2, 0x0) == 0, "raster write on att 1 (DONT_CARE) splits pass");

    printf("%s: %s\n", __FILE__, fails ? "FAILED" : "ok");
    return fails != 0;
}
