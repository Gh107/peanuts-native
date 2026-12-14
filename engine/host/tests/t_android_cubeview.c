// PEANUTS(upstream-candidate): a cube view's layer range as Vulkan counts it (engine/gfx/vk_android/vka_cubeview.h; vka_tex.c cube_view_layers, view_of, storage_subres):
// NVN counts a cube view's layers in cubes, Vulkan in faces. A count that is not whole cubes is read in cubes over a cube-compatible image that holds them; nothing else changes
#include <stdio.h>
#include "../../gfx/vk_android/vka_cubeview.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

// (set, m0, n, cube target, shader cube, compatible, faces) → how, a0, na (a0 / na start at 77 / 88: left alone when how is 0)
static int run(int set, uint32_t m0, uint32_t n, int tgt, int shc, int compat, uint32_t faces, uint32_t *a0, uint32_t *na) {
    *a0 = 77; *na = 88; return cube_view_range(set, m0, n, tgt, shc, compat, faces, a0, na);
}

int main(void) {
    uint32_t a0, na; int h;
    // Cube target, counted in cubes
    h = run(1, 0, 1, 1, 0, 1, 6, &a0, &na);    CHECK(h == 1 && a0 == 0 && na == 6, "a CUBEMAP view of layers 0 + 1 over 6 faces was not its six faces (h %d, %u + %u)", h, a0, na);
    h = run(1, 0, 1, 1, 1, 1, 6, &a0, &na);    CHECK(h == 1 && a0 == 0 && na == 6, "the shader's cube changed a cube target's reading (h %d)", h);
    h = run(1, 1, 1, 1, 0, 1, 12, &a0, &na);   CHECK(h == 1 && a0 == 6 && na == 6, "a CUBEMAP view of the second cube was not faces 6 + 6 (%u + %u)", a0, na);
    h = run(1, 1, 2, 1, 0, 1, 18, &a0, &na);   CHECK(h == 1 && a0 == 6 && na == 12, "a partial CUBEMAP_ARRAY view of cubes 1 + 2 was not faces 6 + 12 (%u + %u)", a0, na);
    h = run(1, 0, 85, 1, 0, 1, 510, &a0, &na); CHECK(h == 1 && a0 == 0 && na == 510, "an 85-cube array view was not its 510 faces (%u + %u)", a0, na);
    // Left as they were
    h = run(1, 1, 1, 1, 0, 1, 6, &a0, &na);    CHECK(h == 0 && a0 == 77 && na == 88, "a cube view past the image's cubes was changed (h %d)", h);
    h = run(1, 0, 6, 1, 0, 1, 12, &a0, &na);   CHECK(h == 0, "a count of whole cubes of faces (6) was read in cubes");
    h = run(1, 0, 12, 1, 0, 1, 72, &a0, &na);  CHECK(h == 0, "a count of whole cubes of faces (12) was read in cubes");
    h = run(1, 0, 1, 1, 0, 0, 6, &a0, &na);    CHECK(h == 0, "a view of an image that is not cube-compatible was changed");
    h = run(0, 0, 0, 1, 0, 1, 6, &a0, &na);    CHECK(h == 0, "a view that sets no layers was changed");
    h = run(1, 2, 0, 1, 0, 1, 12, &a0, &na);   CHECK(h == 0, "a view counting the rest of the layers (0) was changed");
    h = run(1, 0, 1, 0, 0, 1, 6, &a0, &na);    CHECK(h == 0, "a 2D-array view of one layer not sampled as a cube was changed");
    // Another target sampled as a cube: six faces from its first layer
    h = run(1, 0, 1, 0, 1, 1, 6, &a0, &na);    CHECK(h == 2 && a0 == 0 && na == 6, "a one-layer view sampled as a cube was not six faces (h %d, %u + %u)", h, a0, na);
    h = run(1, 6, 1, 0, 1, 1, 12, &a0, &na);   CHECK(h == 2 && a0 == 6 && na == 6, "a one-layer view of layer 6 sampled as a cube was not faces 6 + 6 (%u + %u)", a0, na);
    h = run(1, 1, 1, 0, 1, 1, 6, &a0, &na);    CHECK(h == 0, "a view sampled as a cube past the image's faces was changed");
    h = run(1, 0, 7, 0, 1, 1, 12, &a0, &na);   CHECK(h == 0, "a view of 7 layers of another target sampled as a cube was changed");
    h = run(1, 0, 1, 0, 1, 0, 6, &a0, &na);    CHECK(h == 0, "a view sampled as a cube over an image that is not cube-compatible was changed");
    printf("%s: %s\n", __FILE__, fails ? "FAILED" : "ok");
    return fails != 0;
}
