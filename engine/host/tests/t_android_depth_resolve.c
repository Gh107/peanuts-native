// The render graph leaves multisample depth resolve to the replay (exec/clear_shaders.rs).
#include <stdio.h>
#include "../../include/pn_rendergraph.h"

static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    enum { DEPTH = 3 };
    CHECK(pn_rg_t2t_path(false, DEPTH, DEPTH, false, true, false) == PN_RG_T2T_NONE, "pn_rg_t2t_path leaves MSAA depth resolve to copy_t2t's resolve branch");
    printf("%s: %s\n", __FILE__, fails ? "FAILED" : "ok");
    return fails != 0;
}
