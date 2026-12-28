// Default gates via rt-config (pn_epoch_legacy_default): below epoch returns old default; at/above, unknown, and NULL return false.
#include <stdint.h>
#include <stdio.h>
#include "../../include/pn_engine_config.h"
static int fails;
#define CHECK(c, ...) do { if (!(c)) { fails++; printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)
int main(void) {
    static const struct { const char *k; uint32_t e; double d; } g[] = {
        {"DM_VK_IMG_DECL_REMAKE", 1u, 0.0}, {"DM_VK_IMG_DEAD", 2u, 0.0},
        {"DM_VK_TEX_LINGER_FRESH", 2u, 0.0}, {"DM_VK_IMG_GPU_ONCE", 3u, 0.0},
        {"DM_VK_REUP_SAME", 3u, 0.0}, {"DM_VK_UB_INC", 3u, 0.0},
        {"DM_VK_QUAD_DERIV", 4u, 0.0}, {"DM_VK_UPLOAD_FINITE", 4u, 0.0},
    };
    double old = -99.0; uint32_t ep = 99u;
    for (size_t i = 0; i < sizeof(g) / sizeof(g[0]); i++) {
        CHECK(pn_epoch_legacy_default(g[i].k, 0u, &old, &ep) && old == g[i].d && ep == g[i].e, "%s b=0", g[i].k);
        CHECK(pn_epoch_legacy_default(g[i].k, g[i].e - 1u, &old, &ep) && old == g[i].d && ep == g[i].e, "%s <ep", g[i].k);
        old = -99.0; ep = 99u;
        CHECK(!pn_epoch_legacy_default(g[i].k, g[i].e, &old, &ep) && old == -99.0 && ep == 99u, "%s ==ep", g[i].k);
        CHECK(!pn_epoch_legacy_default(g[i].k, g[i].e + 1u, &old, &ep) && old == -99.0 && ep == 99u, "%s >ep", g[i].k);
    }
    CHECK(!pn_epoch_legacy_default("UNKNOWN_GATE_KEY", 0u, &old, &ep) && !pn_epoch_legacy_default("", 0u, &old, &ep), "unknown");
    CHECK(!pn_epoch_legacy_default(NULL, 0u, &old, &ep) && !pn_epoch_legacy_default(g[0].k, 0u, NULL, &ep) && !pn_epoch_legacy_default(g[0].k, 0u, &old, NULL), "null");
    if (fails) return 1;
    printf("t_android_dgate: ok\n");
    return 0;
}
