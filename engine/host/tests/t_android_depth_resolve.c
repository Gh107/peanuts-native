// PEANUTS(upstream-candidate): validate the embedded depth copy / sampler2DMS depth resolve SPIR-V shaders (engine/gfx/vk_android/vka_depthcopy_spv.h)
#include <stdio.h>
#include "../../gfx/vk_android/vka_depthcopy_spv.h"
#include "../../gfx/vk_android/vka_t2tpath.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static void check_spv(const char *name, const uint32_t *w, size_t nwords) {
    CHECK(nwords >= 5, "%s too short", name);
    CHECK(w[0] == 0x07230203u, "%s bad SPIR-V magic %#x", name, w[0]);
    CHECK(w[1] >= 0x00010000u && w[1] <= 0x00010600u, "%s unexpected SPIR-V version %#x", name, w[1]);
    CHECK(w[3] > 0, "%s ID bound must be positive", name);
    CHECK(w[4] == 0, "%s reserved header word must be 0", name);
}

int main(void) {
    size_t ncopy = sizeof vka_depthcopy_frag / sizeof vka_depthcopy_frag[0];
    size_t nres = sizeof vka_depthresolve_frag / sizeof vka_depthresolve_frag[0];
    check_spv("vka_depthcopy_frag", vka_depthcopy_frag, ncopy);
    check_spv("vka_depthresolve_frag", vka_depthresolve_frag, nres);
    CHECK(ncopy != nres, "resolve shader must be distinct from single-sample copy shader");
    enum { DEPTH = 3 };
    CHECK(t2t_path(0, DEPTH, DEPTH, 0, 1, 0) == T2T_NONE, "t2t_path leaves MSAA depth resolve to copy_t2t's resolve branch");
    printf("%s: %s\n", __FILE__, fails ? "FAILED" : "ok");
    return fails != 0;
}
