// unit test for engine/gfx/vk_android/vka_sparse_plain.h (profile sparse_plain_all, DM_VK_SPARSE_PLAIN_ALL):
// what it turns on for every game since 0.1.11, and off, is tested where it is decided: crates/rt-texture src/content.rs (which textures are tracked), src/writeback.rs
// mirror_mip_ok (2D_ARRAY mip copies) and crates/rt-vk-backend tests/c_writes (SPARSE plain-pool destinations).
#include <stdio.h>
#include "../../gfx/vk_android/vka_sparse_plain.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    // sparse_plain_all_default(profile): the profile's value as game.py writes it (0 not set, 1 on, 2 off)
    CHECK(sparse_plain_all_default(VKA_SPARSE_PLAIN_UNSET) == 1, "a profile without sparse_plain_all must take the default, on");
    CHECK(sparse_plain_all_default(VKA_SPARSE_PLAIN_ON) == 1, "sparse_plain_all on must stay on");
    CHECK(sparse_plain_all_default(VKA_SPARSE_PLAIN_OFF) == 0, "sparse_plain_all off must turn it off for its game");
    CHECK(VKA_SPARSE_PLAIN_UNSET == 0 && VKA_SPARSE_PLAIN_ON == 1 && VKA_SPARSE_PLAIN_OFF == 2, "the values must match game.py's SPARSE_PLAIN_VALUE");
    printf("%s: %s\n", __FILE__, fails ? "FAILED" : "ok");
    return fails != 0;
}
